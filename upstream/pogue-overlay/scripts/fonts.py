#!/usr/bin/env python3
"""Make core/fonts/ from the full Noto fonts: run it after changing a translation in Chinese, Japanese or Korean, or
core/fonts/hosts.txt, which has the characters of the texts hosts give the menu in these languages.

usage: scripts/fonts.py <folder of NotoSans*.ttf> <folder of NotoSansCJK-*.ttc>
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
# alphabets whose letters change with their neighbours: all of each, with what joins and separates letters
JOINERS = [(0x200C, 0x200F), (0x25CC, 0x25CC)]
ALPHABETS = {"hi": ("Devanagari", [(0x900, 0x97F)]), "th": ("Thai", [(0xE00, 0xE7F)]),
             "ar": ("Arabic", [(0x600, 0x6FF)])}
# the words of the clock and dates, and the languages' own names
EXTRA = {"zh-CN": "上午下午年月日星期一二三四五六简体中文", "zh-TW": "上午下午年月日星期一二三四五六繁體中文",
         "ja": "午前午後年月日日本語", "ko": "오전오후년월일한국어"}
FACE = {"zh-CN": "Noto Sans CJK SC", "zh-TW": "Noto Sans CJK TC", "ja": "Noto Sans CJK JP", "ko": "Noto Sans CJK KR"}


def write(font, chars, path, features=("kern", "mark", "mkmk", "ccmp", "locl", "calt", "liga")):
    o = subset.Options(hinting=False, glyph_names=False, notdef_outline=False, name_IDs=[0, 1, 2, 13, 14],
                       layout_features=list(features), drop_tables=["vhea", "vmtx", "VORG", "BASE"])
    o.desubroutinize = False
    s = subset.Subsetter(o)
    s.populate(unicodes=chars)
    s.subset(font)
    font.save(path)
    print(f"{path.name}: {len(chars)} characters asked for, {path.stat().st_size} bytes")


def text(lang):
    po = (root / f"i18n/{lang}.po").read_text(encoding="utf8")
    hosts = dict(line.split(": ", 1) for line in (out / "hosts.txt").read_text(encoding="utf8").splitlines())
    return "".join(re.findall(r'^msgstr "(.*)"$', po, re.M)) + EXTRA[lang] + hosts[lang]


def every(ranges):
    return {c for a, b in ranges for c in range(a, b + 1)}


def main(folder, cjk):
    folder, cjk = pathlib.Path(folder), pathlib.Path(cjk)
    for name in ("regular", "bold"):
        write(TTFont(folder / f"NotoSans-{name.title()}.ttf"), every(LATIN), out / f"latin-{name}.ttf")
        for lang, (script, ranges) in ALPHABETS.items():
            # with the features shaping needs, but not the ones a reader has to ask for
            every_feature = subset.Options().layout_features
            write(TTFont(folder / f"NotoSans{script}-{name.title()}.ttf"), every(ranges + JOINERS), out / f"{lang}-{name}.ttf", every_feature)
    for name in ("regular", "bold"):
        path = cjk / f"NotoSansCJK-{name.title()}.ttc"
        for lang, face in FACE.items():
            font = next(f for f in TTCollection(path, lazy=True).fonts if f["name"].getDebugName(1) == face)
            write(font, {ord(c) for c in text(lang) if ord(c) >= 0x1100 and not 0x1E00 <= ord(c) < 0x2100},
                  out / f"{lang}-{name}.otf")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    main(*sys.argv[1:])
