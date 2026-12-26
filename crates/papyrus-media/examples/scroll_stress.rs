//! Generate a disposable editor stress document without external assets.
use std::io::{self, Write};
fn main() -> io::Result<()> {
    let root = std::env::temp_dir().join(format!("papyrus-scroll-{}", std::process::id()));
    std::fs::create_dir(&root)?;
    let image = image::RgbImage::from_fn(720, 216, |x, y| {
        let colors = [
            [31u8, 63, 83],
            [46, 116, 131],
            [117, 173, 155],
            [239, 205, 143],
            [214, 115, 79],
        ];
        image::Rgb(colors[(((x + y / 2) / 144) % 5) as usize])
    });
    image
        .save(root.join("card.png"))
        .map_err(io::Error::other)?;
    let path = root.join("sample.md");
    let mut out = io::BufWriter::new(std::fs::File::create_new(&path)?);
    writeln!(
        out,
        "# 旅行笔记\n\n{}\n\n| 地点 | 交通方式 | 备注 |\n| --- | --- | --- |\n| 码头 | 步行 | **轮渡**每小时一班 |\n| 车站 | 公交 |  |\n\n![色卡](card.png)\n\n下一个目的地\n",
        "从码头出发，沿河步行（经过旧车站），看看路边的花。Papyrus 在这里记录天气、路线和时间。"
            .repeat(3)
    )?;
    writeln!(out, "| 地点 | 交通方式 | 备注 |\n| --- | --- | --- |")?;
    for i in 1..=500 {
        writeln!(out, "| 第 {i} 站 | 步行 | 前往码头 |")?
    }
    writeln!(
        out,
        "\n{}\n```rust\n{}```\n",
        "- 清单\n".repeat(1000),
        "let x = 23;\n".repeat(5000)
    )?;
    for i in 1..=20000 {
        writeln!(out, "段落 {i}。\n")?
    }
    out.flush()?;
    println!("{}", path.display());
    Ok(())
}
