use super::{FRAMES, Frame, Job, Layer, Output, PIXELS, RgbaImage, Slot, size};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::Delay;
use serde_json::{Value, json};

const BYTES: usize = 5 << 20;

fn number(value: &Value) -> Result<u32, &'static str> {
    value
        .as_u64()
        .and_then(|n| n.try_into().ok())
        .ok_or("Invalid image parameter.")
}

fn bytes(value: &Value) -> Result<Vec<u8>, &'static str> {
    let data = value.as_str().ok_or("Missing image buffer.")?;
    if data.is_empty() || data.len() > BYTES.div_ceil(3) * 4 {
        return Err("Invalid image buffer length.");
    }
    let decoded = STANDARD.decode(data).map_err(|_| "Invalid image data.")?;
    if decoded.len() > BYTES {
        return Err("Image exceeds the worker limit.");
    }
    Ok(decoded)
}

fn rgba(source: &Value) -> Result<RgbaImage, &'static str> {
    let w = number(&source["width"])?;
    let h = number(&source["height"])?;
    let len = size(w, h)? * 4;
    let data = bytes(&source["data"])?;
    if data.len() != len {
        return Err("Expected RGBA pixels.");
    }
    RgbaImage::from_raw(w, h, data).ok_or("Expected RGBA pixels.")
}

pub(crate) fn run(args: &[Value]) -> Result<Value, String> {
    let [Value::String(op), Value::Array(items), width, height] = args else {
        return Err("Invalid image request.".into());
    };
    let _slot = Slot::acquire()?;
    let width = number(width)?;
    let height = number(height)?;
    let job = match (op.as_str(), items.as_slice()) {
        ("decode", [data]) => Job::Decode(bytes(data)?),
        ("text", [options]) => {
            size(width, 1)?;
            let text = options["text"].as_str().ok_or("Missing text.")?;
            let px = options["size"].as_f64().ok_or("Missing font size.")? as f32;
            let padding = number(&options["padding"])?;
            if text.is_empty()
                || text.len() > 2048
                || !(1.0..=128.0).contains(&px)
                || padding > 128
                || padding * 2 >= width
            {
                return Err("Invalid text length, font size or padding.".into());
            }
            Job::Text {
                text: text.to_owned(),
                width,
                font: match options["font"].as_str() {
                    Some("sans-serif") => 0,
                    Some("serif") => 1,
                    Some("monospace") => 2,
                    _ => return Err("Unknown font family.".into()),
                },
                px,
                padding,
                color: number(&options["color"])?,
                background: number(&options["background"])?,
            }
        }
        ("png", [item]) => Job::Png(rgba(item)?),
        ("gif", items) if (1..=FRAMES).contains(&items.len()) => {
            if size(width, height)? * items.len() * 4 > BYTES {
                return Err("GIF exceeds the worker limit.".into());
            }
            let mut frames = Vec::new();
            for item in items {
                let image = rgba(item)?;
                let delay = number(&item["delay"])?;
                if delay > 655350 || image.dimensions() != (width, height) {
                    return Err("Invalid frame delay or dimensions.".into());
                }
                frames.push(Frame::from_parts(
                    image,
                    0,
                    0,
                    Delay::from_numer_denom_ms((delay + 5) / 10 * 10, 1),
                ));
            }
            Job::Gif(frames)
        }
        ("canvas", items) if items.len() <= FRAMES => {
            if size(width, height)? * 4 > BYTES {
                return Err("Canvas exceeds the worker limit.".into());
            }
            let mut layers = Vec::new();
            let mut drawn = 0;
            let mut input = 0;
            for item in items {
                let image = rgba(&item["image"])?;
                input += image.as_raw().len();
                if input > BYTES {
                    return Err("Layers exceed the worker limit.".into());
                }
                let width = number(&item["width"])?;
                let height = number(&item["height"])?;
                drawn += size(width, height)?;
                if drawn > PIXELS {
                    return Err("Too many canvas pixels.".into());
                }
                let rotate = number(&item["rotate"])?;
                if !matches!(rotate, 0 | 90 | 180 | 270) {
                    return Err("Invalid rotation.".into());
                }
                let coord = |key: &str| {
                    item[key]
                        .as_i64()
                        .and_then(|n| i32::try_from(n).ok())
                        .ok_or("Invalid image position.")
                };
                layers.push(Layer {
                    image,
                    x: coord("x")?,
                    y: coord("y")?,
                    width,
                    height,
                    rotate,
                    flip_x: item["flipX"].as_bool().unwrap_or(false),
                    flip_y: item["flipY"].as_bool().unwrap_or(false),
                });
            }
            Job::Canvas(width, height, layers)
        }
        _ => return Err("Invalid image operation or frame count.".into()),
    };
    match job.run().map_err(|e| e.to_string())? {
        Output::Bytes(data) if data.len() <= BYTES => Ok(Value::String(STANDARD.encode(data))),
        Output::Frames(frames) if frames.iter().map(|f| f.buffer().as_raw().len()).sum::<usize>() <= BYTES => {
            Ok(Value::Array(frames.into_iter().map(|f| {
                let (ms, divisor) = f.delay().numer_denom_ms();
                let image = f.into_buffer();
                json!({"width":image.width(),"height":image.height(),"delay":ms / divisor,"data":STANDARD.encode(image.into_raw())})
            }).collect()))
        }
        _ => Err("Image exceeds the worker limit.".into()),
    }
}

#[test]
fn image_worker_rejects_malformed_inputs() {
    let pixel = json!({"width":1,"height":1,"data":"AAAAAA==","delay":0});
    for request in [
        json!(["png", [{"width":1,"height":1,"data":"AA=="}],0,0]),
        json!(["canvas", [], 4096, 4096]),
        json!(["gif", [pixel], 2, 1]),
        json!(["gif", vec![&pixel; FRAMES + 1], 1, 1]),
        json!(["canvas", [{"image":pixel,"width":1,"height":1,"x":0,"y":0,"rotate":45}],1,1]),
    ] {
        assert!(run(request.as_array().unwrap()).is_err());
    }
}
