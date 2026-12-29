//! 设置中心列表/预览用系统内置项小图标（纯 Rust SDF 8x 超采样抗锯齿）。
//! 在深色 `#1F1F1F` 与浅色 `#F9F9FB` 背景上都使用高对比蓝/银灰配色。

use crate::scan::IconRgba;

type Pt = (f32, f32);

fn seg_d(p: Pt, a: Pt, b: Pt) -> f32 {
    let (pax, pay) = (p.0 - a.0, p.1 - a.1);
    let (bax, bay) = (b.0 - a.0, b.1 - a.1);
    let bb = bax * bax + bay * bay;
    let h = if bb > 1e-6 {
        ((pax * bax + pay * bay) / bb).clamp(0.0, 1.0)
    } else {
        0.0
    };
    ((pax - bax * h).powi(2) + (pay - bay * h).powi(2)).sqrt()
}

fn poly_d(p: Pt, pts: &[Pt], closed: bool) -> f32 {
    let mut d = f32::MAX;
    for w in pts.windows(2) {
        d = d.min(seg_d(p, w[0], w[1]));
    }
    if closed && pts.len() >= 2 {
        d = d.min(seg_d(p, *pts.last().unwrap(), pts[0]));
    }
    d
}

fn circle_d(p: Pt, c: Pt, r: f32) -> f32 {
    ((p.0 - c.0).powi(2) + (p.1 - c.1).powi(2)).sqrt() - r
}

fn box_d(p: Pt, c: Pt, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = (p.0 - c.0).abs() - (hx - r);
    let qy = (p.1 - c.1).abs() - (hy - r);
    (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r
}

fn stroke_for(uid: &str, p: Pt) -> f32 {
    const W: f32 = 4.0;
    match uid {
        "sys:open" | "sys:default_open" => {
            // 文件夹 + 向右打开箭头
            let f = poly_d(
                p,
                &[
                    (16.0, 28.0),
                    (16.0, 76.0),
                    (84.0, 76.0),
                    (84.0, 38.0),
                    (46.0, 38.0),
                    (38.0, 27.0),
                ],
                true,
            ) - W;
            let a1 = seg_d(p, (38.0, 57.0), (92.0, 57.0)) - W;
            let a2 = poly_d(p, &[(76.0, 45.0), (92.0, 57.0), (76.0, 69.0)], false) - W;
            f.min(a1).min(a2)
        }
        "sys:83" => {
            // 应用窗口 + 右上外跳箭头（打开方式）
            let win = box_d(p, (42.0, 52.0), 26.0, 28.0, 5.0).abs() - W;
            let a1 = seg_d(p, (48.0, 48.0), (84.0, 14.0)) - W;
            let a2 = poly_d(p, &[(66.0, 14.0), (84.0, 14.0), (84.0, 32.0)], false) - W;
            win.min(a1).min(a2)
        }
        "sys:25" => {
            // 剪刀：两个圆环 + 交叉刃
            let c1 = circle_d(p, (28.0, 74.0), 11.0).abs() - 3.4;
            let c2 = circle_d(p, (70.0, 74.0), 11.0).abs() - 3.4;
            let b1 = seg_d(p, (35.0, 65.0), (76.0, 16.0)) - W;
            let b2 = seg_d(p, (63.0, 65.0), (22.0, 16.0)) - W;
            c1.min(c2).min(b1).min(b2)
        }
        "sys:26" => {
            // 复制：两个叠放的圆角方框
            let back = box_d(p, (36.0, 36.0), 22.0, 22.0, 4.0).abs() - W;
            let front = box_d(p, (62.0, 62.0), 22.0, 22.0, 4.0).abs() - W;
            back.min(front)
        }
        "sys:18" => {
            // 回收桶（删除）：桶盖 + 提手 + 桶身 + 竖棱
            let lid = seg_d(p, (22.0, 28.0), (78.0, 28.0)) - W;
            let handle = poly_d(
                p,
                &[(39.0, 28.0), (39.0, 19.0), (61.0, 19.0), (61.0, 28.0)],
                false,
            ) - 3.4;
            let body = poly_d(
                p,
                &[(30.0, 28.0), (34.0, 84.0), (66.0, 84.0), (70.0, 28.0)],
                false,
            ) - W;
            let rib1 = seg_d(p, (43.0, 41.0), (45.0, 72.0)) - 3.2;
            let rib2 = seg_d(p, (57.0, 41.0), (55.0, 72.0)) - 3.2;
            lid.min(handle).min(body).min(rib1).min(rib2)
        }
        "sys:20" => {
            // 属性：圆角卡片 + i 信息点与竖线 + 横线
            let card = box_d(p, (50.0, 50.0), 33.0, 35.0, 6.0).abs() - W;
            let bar = seg_d(p, (50.0, 44.0), (50.0, 68.0)) - 4.5;
            let dot = circle_d(p, (50.0, 30.0), 4.8).abs() - 2.5;
            card.min(bar).min(dot)
        }
        "sys:17" => {
            // 创建快捷方式：方框 + 右下小折角箭头
            let sq = box_d(p, (46.0, 48.0), 28.0, 30.0, 5.0).abs() - W;
            let a1 = seg_d(p, (52.0, 58.0), (88.0, 88.0)) - W;
            let a2 = poly_d(p, &[(72.0, 88.0), (88.0, 88.0), (88.0, 72.0)], false) - W;
            sq.min(a1).min(a2)
        }
        "sys:19" => {
            // 重命名：铅笔斜线 + 底线
            let pen = poly_d(
                p,
                &[(24.0, 74.0), (68.0, 18.0), (82.0, 32.0), (38.0, 88.0)],
                true,
            ) - 3.6;
            let line = seg_d(p, (20.0, 88.0), (64.0, 88.0)) - W;
            pen.min(line)
        }
        "sys:27" => {
            // 粘贴：夹板轮廓
            let bd = box_d(p, (50.0, 52.0), 28.0, 32.0, 4.0).abs() - W;
            let clip = box_d(p, (50.0, 20.0), 15.0, 8.0, 3.0).abs() - 3.4;
            bd.min(clip)
        }
        "sys:77" => {
            // 发送到：纸飞机轮廓
            poly_d(
                p,
                &[(14.0, 48.0), (86.0, 18.0), (66.0, 84.0), (48.0, 58.0)],
                true,
            )
            .abs()
                - 3.8
        }
        "sys:29" => {
            // 还原以前的版本：逆时针回转箭头（圆环缺口 + 箭头）
            let ring = circle_d(p, (50.0, 52.0), 28.0).abs() - W;
            let head = poly_d(p, &[(20.0, 24.0), (24.0, 48.0), (48.0, 42.0)], false) - W;
            ring.min(head)
        }
        "sys:79" | "sys:80" => {
            poly_d(
                p,
                &[
                    (14.0, 26.0),
                    (14.0, 80.0),
                    (86.0, 80.0),
                    (86.0, 38.0),
                    (46.0, 38.0),
                    (38.0, 26.0),
                ],
                true,
            ) - W
        }
        _ => box_d(p, (50.0, 50.0), 26.0, 26.0, 6.0).abs() - W,
    }
}

fn color_for(uid: &str) -> (f32, f32, f32) {
    match uid {
        "sys:18" => (224.0, 82.0, 86.0), // 删除用柔和红，深/浅底都醒目
        "sys:open" | "sys:default_open" | "sys:83" | "sys:25" | "sys:26" | "sys:20" => {
            (20.0, 128.0, 245.0) // 主核心项用明亮蓝
        }
        _ => (120.0, 152.0, 196.0), // 次级系统项用银蓝灰，深底也清晰
    }
}

pub fn system_icon_rgba(uid: &str, size: usize) -> IconRgba {
    let ss = 6usize;
    let grid = size * ss;
    let cell = 100.0f32 / grid as f32;
    let (sr, sg, sb) = color_for(uid);
    let mut rgba = vec![0u8; size * size * 4];
    for oy in 0..size {
        for ox in 0..size {
            let mut acc = 0.0f32;
            for sy in 0..ss {
                let y = ((oy * ss + sy) as f32 + 0.5) * cell;
                for sx in 0..ss {
                    let x = ((ox * ss + sx) as f32 + 0.5) * cell;
                    let d = stroke_for(uid, (x, y));
                    acc += (0.5 - d / cell).clamp(0.0, 1.0);
                }
            }
            let a = (acc / (ss * ss) as f32).clamp(0.0, 1.0);
            let i = (oy * size + ox) * 4;
            rgba[i] = (sr * a + 0.5) as u8;
            rgba[i + 1] = (sg * a + 0.5) as u8;
            rgba[i + 2] = (sb * a + 0.5) as u8;
            rgba[i + 3] = (a * 255.0 + 0.5) as u8;
        }
    }
    IconRgba {
        w: size,
        h: size,
        rgba,
    }
}
