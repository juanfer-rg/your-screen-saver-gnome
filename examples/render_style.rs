//! Renders frames of a style off screen into PNG files, with real photos,
//! to look at a style without opening the screensaver:
//!
//! ```text
//! cargo run --example render_style -- <style> <photo folder> <out dir> \
//!     [--size 1920x1080] [--scale 1.0] [--speed 1.0] <seconds>...
//! ```
//!
//! Photos are decoded synchronously as soon as the style asks for them.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use gtk::prelude::*;
use gtk::{gdk, graphene, gsk};
use rand::seq::SliceRandom;

use yourscreensaver::loader::{decode, LoadRequest};
use yourscreensaver::saver::canvas::draw_scene;
use yourscreensaver::saver::scene::{Scene, Viewport};
use yourscreensaver::styles::{self, Photo, StyleContext};

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let (Some(style), Some(folder), Some(out)) = (args.next(), args.next(), args.next()) else {
        bail!("usage: render_style <style> <folder> <out dir> [--size WxH] [--scale S] [--speed F] <seconds>...");
    };
    let (mut width, mut height, mut scale, mut speed) = (1920.0f32, 1080.0f32, 1.0f64, 1.0f64);
    let mut times = Vec::new();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--size" => {
                let size = args.next().context("--size WxH")?;
                let (w, h) = size.split_once('x').context("--size WxH")?;
                (width, height) = (w.parse()?, h.parse()?);
            }
            "--scale" => scale = args.next().context("--scale")?.parse()?,
            "--speed" => speed = args.next().context("--speed")?.parse()?,
            t => times.push(t.parse::<f64>().with_context(|| format!("bad time {t}"))?),
        }
    }
    times.sort_by(f64::total_cmp);
    gtk::init()?;
    let display = gdk::Display::default().context("no display")?;
    // RENDERER=surface uses the renderer GTK would pick for a window
    // (honours GSK_RENDERER, e.g. vulkan); RENDERER=cairo; default: gl.
    let surface = gdk::Surface::new_toplevel(&display);
    let renderer: gsk::Renderer = match std::env::var("RENDERER").as_deref() {
        Ok("surface") => gsk::Renderer::for_surface(&surface).context("no renderer")?,
        Ok("cairo") => gsk::CairoRenderer::new().upcast(),
        _ => gsk::GLRenderer::new().upcast(),
    };
    if !renderer.is_realized() {
        renderer.realize_for_display(&display)?;
    }
    eprintln!("renderer: {}", renderer.type_().name());

    let mut paths: Vec<PathBuf> = std::fs::read_dir(&folder)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "jpg" | "jpeg" | "png"))
        })
        .collect();
    paths.shuffle(&mut rand::rng());
    let mut paths = paths.into_iter().cycle();

    let viewport = Viewport::new(width, height, scale);
    let ctx = StyleContext::new(viewport, speed);
    let mut style = styles::create(&style, &ctx);
    let mut scene = Scene::new();
    std::fs::create_dir_all(&out)?;
    let dt = 1.0 / 30.0;
    let mut now = 0.0;
    let mut next = times.iter().copied().peekable();
    let mut decoded = 0;
    while let Some(&t) = next.peek() {
        let wanted = style.photos_needed(now).min(4);
        for _ in 0..wanted {
            let path: Arc<Path> = Arc::from(paths.next().context("no photos")?.as_path());
            let spec = style.photo_spec();
            let request =
                LoadRequest::new(Arc::clone(&path), spec.target_size(&viewport), spec.fit);
            match decode(&request) {
                Ok(image) => {
                    decoded += 1;
                    style.on_photo(Photo::new(image.into_texture(), path), now)?;
                }
                Err(err) => eprintln!("{}: {err:#}", path.display()),
            }
        }
        style.advance(now, &mut scene)?;
        if now + 1e-9 >= t {
            next.next();
            let snapshot = gtk::Snapshot::new();
            draw_scene(&snapshot, &scene, width, height);
            let node = snapshot.to_node().context("empty scene")?;
            let texture =
                renderer.render_texture(&node, Some(&graphene::Rect::new(0.0, 0.0, width, height)));
            let file = Path::new(&out).join(format!("{}-{t:06.2}.png", style.id()));
            texture.save_to_png(&file)?;
            println!(
                "{} ({} items, {decoded} photos decoded)",
                file.display(),
                scene.item_count()
            );
        }
        now += dt;
    }
    renderer.unrealize();
    Ok(())
}
