#!/usr/bin/env python3
"""纯 Python 标准库程序化绘制 fxClear 应用图标（1024x1024 RGBA PNG），零第三方依赖。"""
import math
import os
import struct
import sys
import zlib

W = H = 1024
THETA = math.radians(38.0)
UX, UY = math.sin(THETA), -math.cos(THETA)   # 手柄朝向（右上）
VX, VY = -UY, UX                              # 垂直于手柄的方向


def smooth_cov(dist: float) -> float:
    # 距离场边缘抗锯齿覆盖率
    v = 0.5 - dist
    return 0.0 if v <= 0.0 else (1.0 if v >= 1.0 else v)


def sd_round_box(dx: float, dy: float, hx: float, hy: float, r: float) -> float:
    qx = abs(dx) - (hx - r)
    qy = abs(dy) - (hy - r)
    ox = max(qx, 0.0)
    oy = max(qy, 0.0)
    return math.hypot(ox, oy) + min(max(qx, qy), 0.0) - r


def squircle_bg_sdf(x: float, y: float) -> float:
    # 圆角半径 232 的 macOS 风格圆角矩形
    return sd_round_box(x - 512.0, y - 512.0, 512.0, 512.0, 232.0)


def shape_sdf(x: float, y: float) -> float:
    # 扫帚手柄：胶囊形（圆角矩形），中心相对刷头中心沿 u 方向偏移 168，半长 180（与刷头重叠 32px 无缝衔接）
    hx = x - 523.0
    hy = y - 470.0
    lx = hx * VX + hy * VY
    ly = hx * UX + hy * UY
    d_handle = sd_round_box(lx, ly, 27.0, 180.0, 27.0)

    # 扫帚头部：宽 330，沿 u 方向从 -118 到 +16
    bx = x - 420.0
    by = y - 602.0
    bs = bx * VX + by * VY
    bt = bx * UX + by * UY
    d_head = sd_round_box(bs, bt - (-46.0), 166.0, 66.0, 34.0)

    d_broom = min(d_handle, d_head)

    # 三条纹理开口（露出背景色）
    d_slots = 1e9
    for off in (-76.0, 0.0, 76.0):
        ds = sd_round_box(bs - off, bt + 82.0, 9.0, 38.0, 8.0)
        d_slots = min(d_slots, ds)
    # 从头部减去槽口，但手柄不受影响
    d_head_cut = max(d_head, -d_slots)
    d_broom = min(d_handle, d_head_cut)

    # 四角星光：超椭圆 p=0.62 产生漂亮的凹边四芒星
    def sparkle(cx, cy, radius):
        dx = abs(x - cx) / radius
        dy = abs(y - cy) / radius
        val = (dx ** 0.62 + dy ** 0.62)
        return (val ** (1.0 / 0.62) - 1.0) * radius * 0.72

    s1 = sparkle(292.0, 278.0, 78.0)
    s2 = sparkle(742.0, 668.0, 54.0)
    return min(d_broom, min(s1, s2))


def build_png(out_path: str) -> None:
    rows = bytearray()
    for y in range(H):
        rows.append(0)  # filter None
        py = y + 0.5
        for x in range(W):
            px = x + 0.5
            # 背景青绿 -> 蓝紫渐变
            t = (px * 0.45 + py * 0.55) / 1024.0
            br = int(20 * (1 - t) + 37 * t)
            bg = int(184 * (1 - t) + 99 * t)
            bb = int(166 * (1 - t) + 235 * t)

            d_bg = squircle_bg_sdf(px, py)
            cov_bg = smooth_cov(d_bg)
            if cov_bg <= 0.0:
                rows.extend((0, 0, 0, 0))
                continue

            # 顶部柔和高光
            hi = max(0.0, 1.0 - py / 640.0) * 0.10
            br = min(255, int(br + (255 - br) * hi))
            bg = min(255, int(bg + (255 - bg) * hi))
            bb = min(255, int(bb + (255 - bb) * hi))

            d_sh = shape_sdf(px, py)
            cov = smooth_cov(d_sh)
            # 轻微柔和投影增强立体感
            shadow_cov = smooth_cov(d_sh - 10.0) if py > 250 else 0.0
            shadow_alpha = shadow_cov * 0.16 if d_sh > 0 else 0.0
            if shadow_alpha > 0 and cov < 1.0:
                br = int(br * (1 - shadow_alpha))
                bg = int(bg * (1 - shadow_alpha))
                bb = int(bb * (1 - shadow_alpha * 0.8))

            # 图标主体：暖白微带薄荷色
            fg_r, fg_g, fg_b = 248, 253, 252
            r = int(br * (1 - cov) + fg_r * cov)
            g = int(bg * (1 - cov) + fg_g * cov)
            b = int(bb * (1 - cov) + fg_b * cov)
            a = int(round(255 * cov_bg))
            rows.extend((r, g, b, a))

    def chunk(tag: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)

    png = bytearray(b"\x89PNG\r\n\x1a\n")
    png += chunk(b"IHDR", struct.pack(">IIBBBBB", W, H, 8, 6, 0, 0, 0))
    png += chunk(b"IDAT", zlib.compress(bytes(rows), 6))
    png += chunk(b"IEND", b"")
    os.makedirs(os.path.dirname(os.path.abspath(out_path)), exist_ok=True)
    with open(out_path, "wb") as f:
        f.write(png)
    print(f"Icon PNG written: {out_path}")


if __name__ == "__main__":
    target = sys.argv[1] if len(sys.argv) > 1 else "build/icon/icon_1024x1024.png"
    build_png(target)
