#!/usr/bin/env python3
"""将 Source Han Sans SC (思源黑体，SIL OFL 1.1 许可) 子集化并转为 TrueType TTF 供 fxClear 内嵌。

保留：ASCII 全字符、GB2312 常用汉字（6763 个）、中文标点与常用符号、拉丁扩展。
"""
import os
import sys
from fontTools import subset
from fontTools.ttLib import TTFont, newTable
from fontTools.pens.cu2quPen import Cu2QuPen
from fontTools.pens.ttGlyphPen import TTGlyphPen

WEIGHTS = {
    "Regular": 400,
    "Medium": 500,
    "Bold": 700,
}


def build_charset() -> set:
    chars = set(range(0x20, 0x7F))  # ASCII
    # GB2312 一级+二级汉字 (0xB0A1 - 0xF7FE)
    for hi in range(0xB0, 0xF8):
        for lo in range(0xA1, 0xFF):
            try:
                s = bytes([hi, lo]).decode("gb2312")
                if len(s) == 1:
                    chars.add(ord(s))
            except UnicodeDecodeError:
                pass
    # 常用中文标点、全角符号、箭头、勾叉、几何符号、货币
    extra = (
        "，。！？；：、“”‘’（）【】《》〈〉「」『』〔〕—…·～￥％＋－×÷＝≠≤≥"
        "①②③④⑤⑥⑦⑧⑨⑩"
        "✓✔✕✖✗★☆●○■□▲△▼▽◆◇→←↑↓↔"
        "⌘⌥⌃⇧⌫⏎↩"
    )
    for ch in extra:
        chars.add(ord(ch))
    # 拉丁扩展常用字符（软件名常见重音字母，如 Café, Pokémon）
    for cp in range(0xA0, 0x250):
        chars.add(cp)
    return chars


def otf_to_ttf(otf_path: str, ttf_path: str, chars: set, weight: int, style_name: str) -> None:
    font = TTFont(otf_path)
    # 统一字体家族名与字重元数据，确保 CPUI 把三个字重识别为同一家族的 Regular/Medium/Bold
    font["OS/2"].usWeightClass = weight
    if "head" in font:
        font["head"].macStyle = 1 if weight >= 600 else 0
    family = "fxClear Sans"
    sub_map = {400: "Regular", 500: "Medium", 700: "Bold"}
    style = sub_map.get(weight, style_name)
    name_tbl = font["name"]
    for plat_id, enc_id, lang_id in [(3, 1, 0x409), (1, 0, 0)]:
        name_tbl.setName(family, 1, plat_id, enc_id, lang_id)
        name_tbl.setName(style, 2, plat_id, enc_id, lang_id)
        name_tbl.setName(f"{family}-{style}", 6, plat_id, enc_id, lang_id)
        name_tbl.setName(family, 16, plat_id, enc_id, lang_id)
        name_tbl.setName(style, 17, plat_id, enc_id, lang_id)

    opts = subset.Options()
    opts.retain_gids = False
    opts.name_IDs = [1, 2, 3, 4, 5, 6]
    opts.name_languages = ["*"]
    opts.notdef_outline = True
    opts.recalc_bounds = True
    sub = subset.Subsetter(options=opts)
    sub.populate(unicodes=sorted(chars))
    sub.subset(font)

    assert "CFF " in font, "expected CFF outlines in Source Han Sans OTF"
    glyphOrder = font.getGlyphOrder()
    glyphSet = font.getGlyphSet()
    glyf_glyphs = {}
    metrics = {}
    hmtx_old = font["hmtx"].metrics

    for gname in glyphOrder:
        tt_pen = TTGlyphPen(glyphSet)
        # cu2qu 将三次曲线转为二次曲线，max_err=1.0 对 UI 字体精度足够且体积小
        pen = Cu2QuPen(tt_pen, max_err=1.0, reverse_direction=True)
        glyphSet[gname].draw(pen)
        glyf_glyphs[gname] = tt_pen.glyph()
        metrics[gname] = hmtx_old[gname]

    glyf = newTable("glyf")
    glyf.glyphOrder = glyphOrder
    glyf.glyphs = glyf_glyphs
    font["glyf"] = glyf

    # loca 由 glyf.compile 自动生成
    loca = newTable("loca")
    font["loca"] = loca

    # maxp 需要 TrueType 版本 1.0
    maxp = newTable("maxp")
    maxp.tableVersion = 0x00010000
    maxp.maxZones = 1
    maxp.maxTwilightPoints = 0
    maxp.maxStorage = 0
    maxp.maxFunctionDefs = 0
    maxp.maxInstructionDefs = 0
    maxp.maxStackElements = 0
    maxp.maxSizeOfInstructions = 0
    maxp.maxComponentElements = max(
        (len(g.components) if hasattr(g, "components") else 0) for g in glyf_glyphs.values()
    )
    maxp.maxComponentDepth = 1 if maxp.maxComponentElements > 0 else 0
    font["maxp"] = maxp

    # head 标志位：glyph data format 0
    font["head"].glyphDataFormat = 0
    font["head"].indexToLocFormat = 1
    # post format 3.0 最省空间
    font["post"].formatType = 3.0

    del font["CFF "]
    if "VORG" in font:
        del font["VORG"]

    font["head"].unitsPerEm = font["head"].unitsPerEm
    for g in glyf_glyphs.values():
        g.recalcBounds(glyf)
        if hasattr(g, "xMin") and g.numberOfContours != 0:
            pass
    for gname, g in glyf_glyphs.items():
        adv = hmtx_old[gname][0]
        lsb = getattr(g, "xMin", 0) if g.numberOfContours != 0 else 0
        font["hmtx"].metrics[gname] = (adv, lsb)
    font["maxp"].recalc(font)
    font.sfntVersion = "\x00\x01\x00\x00"
    # 去掉 hinting 指令减小体积并避免误判
    for t in ["fpgm", "prep", "cvt "]:
        if t in font:
            del font[t]
    glyf.compile(font)
    font.save(ttf_path)


def main() -> None:
    out_dir = sys.argv[1] if len(sys.argv) > 1 else "crates/fxapp/assets/fonts"
    os.makedirs(out_dir, exist_ok=True)
    chars = build_charset()
    print(f"字符集大小: {len(chars)} 个码点")
    for name in WEIGHTS:
        src = f"/tmp/font-src/SourceHanSansSC-{name}.otf"
        dst = os.path.join(out_dir, f"SourceHanSansSC-{name}.ttf")
        print(f"子集化并转换 {name} ...")
        otf_to_ttf(src, dst, chars, WEIGHTS[name], name)
        print(f"  -> {dst} ({os.path.getsize(dst) / 1024:.0f} KB)")


if __name__ == "__main__":
    main()
