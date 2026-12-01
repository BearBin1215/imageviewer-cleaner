//! `.reg` 文件解析 —— 用于还原时把注册表写回
//!
//! 只解析本工具自己导出的格式（见 [`crate::sys::registry`] 的 `export_key`），
//! 不覆盖 Windows 注册表编辑器的全部语法，解析逻辑因此可以独立单测。

use crate::error::{Error, Result};
use crate::model::{RegPath, RegRoot};

/// 一个待写回的注册表值
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegEntry {
    pub path: RegPath,
    /// None 表示键的默认值
    pub name: Option<String>,
    pub value: RegValue,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegValue {
    /// `REG_SZ`
    Str(String),
    /// `REG_EXPAND_SZ` —— 含 `%VAR%` 的路径必须保住类型，否则还原后不再展开
    ExpandStr(String),
    /// `REG_DWORD`
    Dword(u32),
    /// `REG_BINARY` 及一切无法用文本表达的类型
    Binary(Vec<u8>),
}

/// 解析结果：出现过的键（含无值键）与值条目
pub struct Parsed {
    /// 所有出现过的键，用于还原时重建——即使它没有任何值
    pub keys: Vec<RegPath>,
    pub entries: Vec<RegEntry>,
}

/// 解析 `.reg` 文本，返回键集合与值条目
pub fn parse_full(text: &str) -> Result<Parsed> {
    let mut entries = Vec::new();
    let mut keys = Vec::new();
    let mut current: Option<RegPath> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with(';') {
            continue;
        }
        if line.starts_with("Windows Registry Editor") {
            continue;
        }
        if let Some(inner) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            let key = parse_key(inner)?;
            keys.push(key.clone());
            current = Some(key);
            continue;
        }
        let Some(eq) = line.find('=') else {
            continue;
        };
        let (lhs, rhs) = line.split_at(eq);
        let rhs = &rhs[1..];
        let Some(path) = current.clone() else {
            return Err(Error::RegFile("值出现在键之前".into()));
        };
        let raw_name = lhs.trim();
        let name = if raw_name == "@" {
            None
        } else {
            // 只剥掉一对包裹引号：名字本身可能含引号，用 trim_matches 会一并删掉
            let inner = raw_name
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .unwrap_or(raw_name);
            Some(unescape(inner))
        };
        entries.push(RegEntry {
            path,
            name,
            value: parse_value(rhs.trim())?,
        });
    }
    Ok(Parsed { keys, entries })
}

/// 校验解析结果里的每个键都位于 `scope` 之内（等于它，或位于它的子树里）。
///
/// `.reg` 是磁盘上的输入，可能被替换成任意内容；调用方在写回注册表之前必须
/// 用这一关把它限制在「本次允许还原的那个键」之内。真实后端与测试替身共用
/// 本函数，避免出现「替身放行、真实环境拒绝」的假通过。
pub fn check_scope(parsed: &Parsed, scope: &RegPath) -> Result<()> {
    for key in parsed
        .keys
        .iter()
        .chain(parsed.entries.iter().map(|e| &e.path))
    {
        if !key.is_within(scope) {
            return Err(Error::RegFile(format!(
                "含作用域之外的键 {}（本次只允许 {} 及其子树）",
                key.full(),
                scope.full()
            )));
        }
    }
    Ok(())
}

fn parse_key(s: &str) -> Result<RegPath> {
    let (root, rest) = if let Some(rest) = s.strip_prefix("HKEY_USERS\\") {
        (RegRoot::Hku, rest)
    } else if let Some(rest) = s.strip_prefix("HKEY_LOCAL_MACHINE\\") {
        (RegRoot::Hklm, rest)
    } else if s == "HKEY_USERS" {
        (RegRoot::Hku, "")
    } else if s == "HKEY_LOCAL_MACHINE" {
        (RegRoot::Hklm, "")
    } else {
        return Err(Error::RegFile(format!("不支持的根键：{s}")));
    };
    Ok(RegPath {
        root,
        sub: rest.to_owned(),
    })
}

fn parse_value(s: &str) -> Result<RegValue> {
    if let Some(hex) = s.strip_prefix("dword:") {
        let v = u32::from_str_radix(hex.trim(), 16)
            .map_err(|e| Error::RegFile(format!("dword 解析失败：{e}")))?;
        return Ok(RegValue::Dword(v));
    }

    // `hex(2):` 是 reg.exe 对 REG_EXPAND_SZ 的十六进制写法（内容为 UTF-16LE
    // 字节），导出时用它把类型原样带回
    if let Some(hex) = s.strip_prefix("hex(2):") {
        return Ok(RegValue::ExpandStr(decode_utf16(&parse_hex_bytes(hex)?)));
    }

    // `hex(1):` 是 reg.exe 对 REG_SZ 的十六进制写法，用于无法安全写成
    // 引号字符串的内容（如含换行的数据）
    if let Some(hex) = s.strip_prefix("hex(1):") {
        return Ok(RegValue::Str(decode_utf16(&parse_hex_bytes(hex)?)));
    }

    if let Some(hex) = s.strip_prefix("hex:") {
        return Ok(RegValue::Binary(parse_hex_bytes(hex)?));
    }

    // 字符串：去掉首尾引号并反转义
    let s = s.trim();
    let inner = s
        .strip_prefix('"')
        .and_then(|x| x.strip_suffix('"'))
        .ok_or_else(|| Error::RegFile(format!("无法识别的值：{s}")))?;
    Ok(RegValue::Str(unescape(inner)))
}

/// 解析 `aa,bb,cc` 形式的十六进制字节串
fn parse_hex_bytes(hex: &str) -> Result<Vec<u8>> {
    if hex.trim().is_empty() {
        return Ok(Vec::new());
    }
    hex.split(',')
        .map(|b| {
            u8::from_str_radix(b.trim(), 16)
                .map_err(|e| Error::RegFile(format!("hex 解析失败：{e}")))
        })
        .collect()
}

/// UTF-16LE 字节 → 字符串（在第一个结尾 0 处截断）。
/// 注册表原始值数据与 `.reg` 十六进制写法共用这一解码。
pub(crate) fn decode_utf16(data: &[u8]) -> String {
    let u16s: Vec<u16> = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&c| c != 0)
        .collect();
    String::from_utf16_lossy(&u16s)
}

/// 反转义 `\\` 与 `\"`
fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试辅助：解析样例文本，只取值条目
    fn round_trip(text: &str) -> Vec<RegEntry> {
        parse_full(text).unwrap().entries
    }

    #[test]
    fn parses_exported_shape() {
        let text = "Windows Registry Editor Version 5.00\r\n\r\n\
[HKEY_USERS\\S-1-5-21-1-2-3-1001\\Software\\RegisteredApplications]\r\n\
\"BaiduNetdiskPlayer\"=\"C:\\\\Program Files\\\\Baidu\\\\BaiduNetdisk\\\\player.exe\"\r\n\
\"Count\"=dword:00000002\r\n\
\"Blob\"=hex:01,02,ff\r\n\
\r\n";

        let entries = round_trip(text);
        assert_eq!(entries.len(), 3);

        assert_eq!(entries[0].path.root, RegRoot::Hku);
        assert_eq!(
            entries[0].path.sub,
            r"S-1-5-21-1-2-3-1001\Software\RegisteredApplications"
        );
        assert_eq!(entries[0].name.as_deref(), Some("BaiduNetdiskPlayer"));
        assert_eq!(
            entries[0].value,
            RegValue::Str(r"C:\Program Files\Baidu\BaiduNetdisk\player.exe".into())
        );

        assert_eq!(entries[1].value, RegValue::Dword(2));
        assert_eq!(entries[2].value, RegValue::Binary(vec![0x01, 0x02, 0xff]));
    }

    #[test]
    fn handles_default_value_and_multiple_keys() {
        let text = "Windows Registry Editor Version 5.00\r\n\r\n\
[HKEY_LOCAL_MACHINE\\Software\\Classes\\A]\r\n\
@=\"default text\"\r\n\
\r\n\
[HKEY_USERS\\S-1-5-18]\r\n\
\"x\"=\"y\"\r\n";

        let e = round_trip(text);
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].name, None, "@ 表示默认值");
        assert_eq!(e[0].path.root, RegRoot::Hklm);
        assert_eq!(e[1].path.root, RegRoot::Hku);
    }

    #[test]
    fn unescapes_quotes_and_backslashes() {
        assert_eq!(unescape(r"a\\b"), r"a\b");
        assert_eq!(unescape(r#"say \"hi\""#), r#"say "hi""#);
    }

    #[test]
    fn rejects_unknown_root() {
        let text = "Windows Registry Editor Version 5.00\r\n\r\n[HKEY_CURRENT_USER\\X]\r\n";
        assert!(parse_full(text).is_err(), "未支持的根键应报错");
    }

    #[test]
    fn parse_full_keeps_value_less_keys() {
        // 无值的容器键也必须被记录，否则还原时无法重建它
        let text = "Windows Registry Editor Version 5.00\r\n\r\n\
[HKEY_USERS\\S-1-5-21-1-2-3-1001_Classes\\BaiduNetdiskPlayerAssociations]\r\n\r\n";
        let parsed = parse_full(text).unwrap();
        assert!(parsed.entries.is_empty(), "无值键不产生值条目");
        assert_eq!(parsed.keys.len(), 1, "但键本身必须被记录以便还原");
        assert!(
            parsed.keys[0]
                .sub
                .contains("BaiduNetdiskPlayerAssociations")
        );
    }
}
