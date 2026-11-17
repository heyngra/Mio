import sys
from pathlib import Path

from fontTools import subset
from fontTools.ttLib import TTFont

ROOT = Path(__file__).resolve().parent.parent
SOURCE = ROOT / ".local/mockup-assets/mplus2/MPLUS2.ttf"
OUT = ROOT / "crates/ui-view/ui/fonts"

UNICODES = (
    "U+0020-007E,U+00A0-024F,U+1E00-1EFF,U+2000-206F,U+20AC,U+2116,U+2122,"
    "U+2190-2195,U+2212,U+2713,U+2715,U+306E,U+308A,U+308F,U+30CE,U+30D5,"
    "U+30EA,U+30EC,U+30F3,U+30FC,U+5176,U+5192,U+53C3,U+58F9,U+6FAA,U+7D42,"
    "U+8086,U+846C,U+8CB3,U+9001,U+967A"
)


def build_subset(target):
    options = subset.Options()
    options.layout_features = ["*"]
    options.name_IDs = ["*"]
    options.name_languages = ["*"]
    options.notdef_outline = True
    options.hinting = False
    font = TTFont(SOURCE)
    subsetter = subset.Subsetter(options)
    subsetter.populate(unicodes=subset.parse_unicodes(UNICODES))
    subsetter.subset(font)
    font.save(target)


def main():
    if not SOURCE.is_file():
        sys.exit(f"missing {SOURCE}")
    target = OUT / "MPLUS2.ttf"
    build_subset(target)
    print(target)


if __name__ == "__main__":
    main()
