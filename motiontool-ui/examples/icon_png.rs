//! Writes MotionTool's icon as a 256 px PNG (for MotionHub and the catalogue):
//!   cargo run --release -p motiontool-ui --example icon_png -- dist\motion-tool.png

#[path = "../src/brand_draw.rs"]
mod brand_draw;

fn main() {
    let out = std::env::args().nth(1).unwrap_or_else(|| "motion-tool.png".into());
    let size = 256;
    let rgba = brand_draw::icon_rgba(size);
    image::save_buffer(&out, &rgba, size, size, image::ColorType::Rgba8).expect("write PNG");
    println!("{out}");
}
