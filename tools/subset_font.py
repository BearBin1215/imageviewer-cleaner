"""生成包含 GB2312 汉字、ASCII 和常用符号的 Noto Sans SC 字体子集。"""

from __future__ import annotations

import argparse
import os
import sys
from pathlib import Path

try:
    from fontTools import subset
    from fontTools.ttLib import TTFont, TTLibError
    from fontTools.varLib import instancer
except ImportError:
    sys.exit("缺少 fonttools，请运行 pip install fonttools。")

ASSETS = Path(__file__).resolve().parents[1] / "crates" / "gui" / "assets"
SYSTEM_NOTO = Path(os.environ.get("SystemRoot", r"C:\Windows")) / "Fonts" / "NotoSansSC-VF.ttf"
REGULAR_WEIGHT = 400
SEMIBOLD_WEIGHT = 600

UI_SYMBOLS = (
    "✓✗⚠→←↑↓"
    "─│┌┐└┘├┤┬┴┼"
    "●○■□·"
    "…—、。，：；！？（）【】《》「」“”‘’"
)


def gb2312_chars() -> list[str]:
    """GB2312 收录的全部汉字（6763 个）"""
    out: set[str] = set()
    for b1 in range(0xB0, 0xF8):
        for b2 in range(0xA1, 0xFF):
            try:
                out.add(bytes([b1, b2]).decode("gb2312"))
            except UnicodeDecodeError:
                continue
    return sorted(out)


def main() -> None:
    ap = argparse.ArgumentParser(description="生成中文字体子集")
    ap.add_argument("--font", help="源字体路径，默认读取 BCT_FONT_SRC 或系统字体目录")
    ap.add_argument("--out", type=Path, default=ASSETS / "font_subset.ttf", help="输出路径")
    args = ap.parse_args()

    specified = args.font or os.environ.get("BCT_FONT_SRC")
    src = Path(specified) if specified else SYSTEM_NOTO
    if not src.is_file():
        sys.exit(f"找不到 Noto Sans SC 可变字体 {src}。可用 --font 指定。")

    try:
        source_font = TTFont(src, recalcTimestamp=False)
    except TTLibError as error:
        sys.exit(f"无法读取 Noto Sans SC 可变字体：{error}")

    with source_font as font:
        axes = font["fvar"].axes if "fvar" in font else ()
        weight = next((axis for axis in axes if axis.axisTag == "wght"), None)
        if (
            font["name"].getBestFamilyName() != "Noto Sans SC"
            or weight is None
            or weight.minValue > REGULAR_WEIGHT
            or weight.maxValue < SEMIBOLD_WEIGHT
        ):
            sys.exit(
                f"请提供支持 {REGULAR_WEIGHT} 至 {SEMIBOLD_WEIGHT} 字重的 Noto Sans SC 可变字体。"
            )

        opts = subset.Options()
        opts.layout_features = ["*"]
        opts.name_IDs = ["*"]
        opts.notdef_outline = True
        opts.recalc_bounds = True

        ascii_chars = "".join(chr(c) for c in range(0x20, 0x7F))
        subsetter = subset.Subsetter(options=opts)
        subsetter.populate(text="".join(gb2312_chars()) + ascii_chars + UI_SYMBOLS)
        subsetter.subset(font)
        instancer.instantiateVariableFont(
            font,
            {"wght": (REGULAR_WEIGHT, REGULAR_WEIGHT, SEMIBOLD_WEIGHT)},
            inplace=True,
            updateFontNames=True,
        )
        # 发布包只有一个 EXE，许可证随字库一同嵌入。
        license_text = (ASSETS / "OFL-NotoSansSC.txt").read_text(encoding="utf-8")
        font["name"].setName(license_text, 13, 3, 1, 0x409)
        args.out.parent.mkdir(parents=True, exist_ok=True)
        subset.save_font(font, str(args.out), opts)

    size_mib = args.out.stat().st_size / 1024**2
    print(f"已用 {src} 生成 {args.out}（{size_mib:.2f} MiB）。")


if __name__ == "__main__":
    main()
