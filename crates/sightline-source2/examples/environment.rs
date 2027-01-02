//! Dev probe: prints how a map is lit and shown (`sightline_source2::environment`)
//! and how many of its glb's meshes find their tint and light probes.
//!
//! ```text
//! cargo run --release -p sightline-source2 --example environment -- <csgo folder> <map>
//! ```

use std::path::Path;

use sightline_source2::environment::{Environment, PostProcessing};
use sightline_source2::mesh_names::Library;
use sightline_source2::texture::Texture;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let (Some(game), Some(map)) = (args.next(), args.next()) else {
        return Err("usage: environment <csgo folder> <map>".into());
    };
    let game = Path::new(&game);
    let vpk = game.join("maps").join(format!("{map}.vpk"));
    let lib = Library::open(&[&vpk, &game.join("pak01_dir.vpk")])?;
    let mut errors = Vec::new();
    let mut e = Environment::read(&lib, &map, &mut errors)?;
    e.read_sky_map(game, &mut errors);
    println!("sun {:?}\nsky {:?}\nfog {:?}", e.sun, e.sky, e.fog);
    println!("exposure {:?} -> {}", e.exposure, e.exposure.bound(1.0));
    println!("{} volumes, {} props", e.probes.len(), e.props.len());
    for l in &e.lamps {
        println!("{l:?}");
    }
    if let Some(file) = e.post_processing.as_ref().and_then(|p| lib.read(p).ok()?) {
        let p = PostProcessing::parse(&file)?;
        println!("{:?}", p.tone);
        if let Some((side, texels)) = p.lut {
            // What the table makes of greys and of some colours.
            for c in [
                [2, 2, 2],
                [4, 4, 4],
                [8, 8, 8],
                [12, 12, 12],
                [16, 4, 4],
                [6, 9, 12],
            ] {
                let at = c.map(|v: usize| v * (side as usize - 1) / 16);
                let i = (at[0] + side as usize * (at[1] + side as usize * at[2])) * 4;
                let from = at.map(|v| v * 255 / (side as usize - 1));
                println!("lut {from:?} -> {:?}", &texels[i..i + 3]);
            }
        }
    }
    let maps = e.lightmaps.as_ref();
    for path in [
        maps.map(|l| &l.irradiance),
        maps.and_then(|l| l.shadows.as_ref()),
        e.probe_atlas.as_ref(),
        e.probe_shadows.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        let file = lib.read(path)?.ok_or("missing texture")?;
        let t = Texture::parse(&file)?;
        println!(
            "{path}: {}x{}x{} format {} flags {:#x} {} mips",
            t.width, t.height, t.depth, t.format, t.flags, t.mips
        );
    }
    println!("errors {errors:?}");
    Ok(())
}
