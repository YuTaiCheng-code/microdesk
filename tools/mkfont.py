# 生成 8x16 点阵字体（ASCII 32..126），输出 Rust const 数组
from PIL import Image, ImageDraw, ImageFont
FONT = "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"
W, H = 8, 16
font = ImageFont.truetype(FONT, 12)
out = []
for c in range(32, 127):
    img = Image.new("L", (W, H), 0)
    d = ImageDraw.Draw(img)
    ch = chr(c)
    # 居中：用 getbbox 计算偏移
    bbox = d.textbbox((0, 0), ch, font=font)
    tw, th = bbox[2] - bbox[0], bbox[3] - bbox[1]
    x = (W - tw) // 2 - bbox[0]
    y = (H - th) // 2 - bbox[1]
    d.text((x, y), ch, fill=255, font=font)
    px = img.load()
    for row in range(H):
        v = 0
        for col in range(W):
            if px[col, row] > 110:
                v |= 1 << (7 - col)
        out.append(v)
print("total bytes", len(out))
lines = []
lines.append("//! 8x16 点阵字体（ASCII 32..126），由 tools/mkfont.py 从 DejaVu Sans Mono 生成。")
lines.append("pub const FONT_W: usize = 8;")
lines.append("pub const FONT_H: usize = 16;")
lines.append("pub const FIRST_CHAR: u8 = 32;")
lines.append("pub static FONT: [u8; %d] = [" % len(out))
for i in range(0, len(out), 16):
    lines.append("    " + ", ".join("0x%02x" % b for b in out[i:i+16]) + ",")
lines.append("];")
open("user/src/font.rs", "w").write("\n".join(lines) + "\n")
