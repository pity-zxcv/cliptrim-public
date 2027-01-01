"""ClipTrim のアプリアイコンを描く（要 Pillow）。

使い方: python tools/make-icon.py
出力: crates/cliptrim-app/resources/cliptrim.ico / cliptrim.png

録画の帯の末尾だけを黄色いトリム枠で残す、という画面と同じ絵。小さいサイズは
縮小でつぶれるため、線の太さと要素をサイズごとに決めて画素の境目に合わせる。
"""

import io
import struct
from pathlib import Path

from PIL import Image, ImageDraw

OUT = Path(__file__).resolve().parent.parent / "crates/cliptrim-app/resources"
SS = 8  # 縁をなめらかにするための倍率
TRIM = (255, 214, 10, 255)  # theme.rs の trim
GRIP = (26, 20, 0, 255)  # theme.rs の trim_fg
INK = (24, 30, 42, 255)

# サイズ: (地の角丸, 帯の左, 枠の左, 枠の右, 上, 下, つまみの幅, 上下の線, 枠の角丸)
# 単位は出力の画素。載っていないサイズは 256 の比率から求める。
SMALL = {
    16: (3, 1, 4, 15, 3, 13, 2, 1, 2),
    20: (4, 1, 5, 19, 4, 16, 3, 2, 3),
    24: (5, 2, 6, 22, 4, 20, 3, 2, 3),
    32: (7, 2, 8, 30, 6, 26, 4, 2, 4),
}
BASE = (56, 18, 64, 238, 48, 208, 30, 16, 30)


def gradient(size, top, bottom):
    g = Image.new("RGBA", (1, size))
    for y in range(size):
        t = y / (size - 1)
        g.putpixel((0, y), tuple(round(a + (b - a) * t) for a, b in zip(top, bottom)) + (255,))
    return g.resize((size, size))


def draw(n):
    spec = SMALL.get(n) or tuple(round(v * n / 256) for v in BASE)
    radius, strip, left, right, top, bottom, handle, rail, corner = (v * SS for v in spec)
    size = n * SS
    img = Image.new("RGBA", (size, size))

    def paste(fill, box, r, corners=(True,) * 4):
        mask = Image.new("L", (size, size))
        x0, y0, x1, y1 = box
        ImageDraw.Draw(mask).rounded_rectangle((x0, y0, x1 - 1, y1 - 1), r, 255, corners=corners)
        img.paste(fill, (0, 0), mask)

    # 暗いタスクバーでも輪郭が残るよう、縁を 1 段明るくする。
    rim = max(SS, 3 * size // 256)
    paste(gradient(size, (112, 118, 132), (66, 70, 80)), (0, 0, size, size), radius)
    paste(gradient(size, (50, 53, 61), (22, 23, 27)), (rim, rim, size - rim, size - rim), radius - rim)
    # 切り落とす側。枠より上下をひかえて沈ませる。
    paste((112, 119, 135, 255), (strip, top + rail, left + corner, bottom - rail), corner // 2,
          (True, False, False, True))
    # 残す側。
    paste(TRIM, (left, top, right, bottom), corner)
    inner = (left + handle, top + rail, right - handle, bottom - rail)
    paste(gradient(size, (214, 232, 250), (132, 164, 204)), inner, corner // 4)
    # 再生マーク。重心が中央に見えるよう少し右へ寄せる。
    h = (inner[3] - inner[1]) * (0.5 if n >= 40 else 0.6)
    w = h * 0.86
    x, y = (inner[0] + inner[2]) / 2 - w * 0.42, (inner[1] + inner[3]) / 2
    ImageDraw.Draw(img).polygon([(x, y - h / 2), (x + w, y), (x, y + h / 2)], fill=INK)
    if n >= 40:
        # つまみの溝。
        w, h = max(SS, round(6 * size / 256)), round(36 * size / 256)
        for cx in (left + handle // 2, right - handle // 2):
            x, y = cx - w // 2, (top + bottom - h) // 2
            paste(GRIP, (x, y, x + w, y + h), w // 2)
    return img.resize((n, n), Image.Resampling.BOX)


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    frames = []
    for n in (16, 20, 24, 32, 40, 48, 64, 96, 128, 256):
        buf = io.BytesIO()
        draw(n).save(buf, "PNG", optimize=True)
        frames.append((n, buf.getvalue()))
    head, body = struct.pack("<HHH", 0, 1, len(frames)), b""
    offset = 6 + 16 * len(frames)
    for n, data in frames:
        head += struct.pack("<BBBBHHII", n % 256, n % 256, 0, 0, 1, 32, len(data), offset + len(body))
        body += data
    (OUT / "cliptrim.ico").write_bytes(head + body)
    draw(512).save(OUT / "cliptrim.png", optimize=True)


if __name__ == "__main__":
    main()
