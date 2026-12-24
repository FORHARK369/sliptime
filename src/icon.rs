//! The app icon, drawn in code: a crescent moon in the accent colour.

pub fn moon(size: u32, accent: [u8; 3]) -> (Vec<u8>, u32, u32) {
    let s = size as f32;
    let r = s * 0.40;
    let (cx, cy) = (s * 0.5, s * 0.5);
    let (ox, oy) = (cx + r * 0.52, cy - r * 0.40);
    let ro = r * 0.86;
    let mut out = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            let mut cov = 0.0;
            // 4x4 supersampling for smooth edges at tiny sizes
            for sy in 0..4 {
                for sx in 0..4 {
                    let px = x as f32 + (sx as f32 + 0.5) / 4.0;
                    let py = y as f32 + (sy as f32 + 0.5) / 4.0;
                    let inside = (px - cx).powi(2) + (py - cy).powi(2) <= r * r;
                    let cut = (px - ox).powi(2) + (py - oy).powi(2) <= ro * ro;
                    if inside && !cut {
                        cov += 1.0 / 16.0;
                    }
                }
            }
            let i = ((y * size + x) * 4) as usize;
            out[i] = accent[0];
            out[i + 1] = accent[1];
            out[i + 2] = accent[2];
            out[i + 3] = (cov * 255.0) as u8;
        }
    }
    (out, size, size)
}
