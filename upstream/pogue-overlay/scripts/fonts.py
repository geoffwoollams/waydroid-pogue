#!/usr/bin/env python3
"""Make core/fonts/ from the full Noto fonts: run it after changing a translation in Chinese, Japanese or Korean.

usage: scripts/fonts.py <NotoSans-Regular.ttf> <NotoSans-Bold.ttf> <NotoSansCJK-Regular.ttc> <NotoSansCJK-Bold.ttc>
Needs fonttools (pip install fonttools).
"""
import pathlib, re, sys
from fontTools import subset
from fontTools.ttLib import TTCollection, TTFont

root = pathlib.Path(__file__).resolve().parent.parent
out = root / "core/fonts"
# Latin with its extensions (Māori, Turkish, Polish, Vietnamese ...), Greek, Cyrillic, punctuation, currency, ™, №, arrows
LATIN = [(0x20, 0x7E), (0xA0, 0x24F), (0x2B0, 0x2FF), (0x300, 0x36F), (0x370, 0x3FF), (0x400, 0x52F), (0x1E00, 0x1EFF),
         (0x2010, 0x2027), (0x202F, 0x203A), (0x20A0, 0x20BF), (0x2100, 0x2122), (0x2212, 0x2212), (0xFFFD, 0xFFFD)]
# the clock's words where it has twelve hours, and full-width punctuation
EXTRA = {"zh-CN": "上午下午", "ja": "午前午後", "ko": "오전오후"}
FACE = {"zh-CN": "Noto Sans CJK SC", "ja": "Noto Sans CJK JP", "ko": "Noto Sans CJK KR"}


def write(font, chars, path):
    o = subset.Options(hinting=False, glyph_names=False, notdef_outline=False, name_IDs=[0, 1, 2, 13, 14],
                       layout_features=["kern", "mark", "mkmk", "ccmp", "locl", "calt", "liga"], drop_tables=["vhea", "vmtx", "VORG", "BASE"])
    o.desubroutinize = False
    s = subset.Subsetter(o)
    s.populate(unicodes=chars)
    s.subset(font)
    font.save(path)
    print(f"{path.name}: {len(chars)} characters asked for, {path.stat().st_size} bytes")


def text(lang):
    po = (root / f"i18n/{lang}.po").read_text(encoding="utf8")
    return "".join(re.findall(r'^msgstr "(.*)"$', po, re.M)) + EXTRA[lang]


def main(regular, bold, cjk_regular, cjk_bold):
    out.mkdir(exist_ok=True)
    for name, path in (("regular", regular), ("bold", bold)):
        write(TTFont(path), {c for a, b in LATIN for c in range(a, b + 1)}, out / f"latin-{name}.ttf")
    for name, path in (("regular", cjk_regular), ("bold", cjk_bold)):
        for lang, face in FACE.items():
            font = next(f for f in TTCollection(path, lazy=True).fonts if f["name"].getDebugName(1) == face)
            write(font, {ord(c) for c in text(lang) if ord(c) >= 0x1100 and not 0x1E00 <= ord(c) < 0x2100},
                  out / f"{lang}-{name}.otf")


if __name__ == "__main__":
    if len(sys.argv) != 5:
        sys.exit(__doc__)
    main(*sys.argv[1:])
