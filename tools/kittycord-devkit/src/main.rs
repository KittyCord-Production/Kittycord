mod core;
#[cfg(feature = "gui")]
mod gui;
mod mcp;

fn main() {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("mcp") => {
            let mut image = None;
            while let Some(a) = args.next() {
                if a == "--image" {
                    image = args.next();
                }
            }
            mcp::run(image);
        }
        Some("-h") | Some("--help") => usage(),
        other => {
            let path = other.map(|s| s.to_string());
            #[cfg(feature = "gui")]
            gui::run(path);
            #[cfg(not(feature = "gui"))]
            {
                let _ = path;
                eprintln!("built without the gui feature; run: kittycord-devkit mcp --image <path>");
            }
        }
    }
}

fn usage() {
    println!("kittycord-devkit [image.exe]       launch the gui (optionally preloading an image)");
    println!("kittycord-devkit mcp --image PATH  run the stdio MCP server");
}
