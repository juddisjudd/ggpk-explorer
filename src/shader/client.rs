//! The client's own shader builder, run in the level generator's machine.

#[cfg(test)]
mod tests {
    use crate::dat::client_image::Image;
    use crate::level_gen::client::{addresses_for, Machine, Source};

    fn compile_names(machine: &mut Machine, paths: &[&str], entity: u64) -> Vec<String> {
        match crate::shader::names::name(machine, crate::shader::names::CLIENT_1_0_0_5, paths, entity) {
            Ok(named) => named.stages.into_iter().map(|(slot, name)| format!("{slot}:{name}")).collect(),
            Err(e) => vec![format!("error {e}")],
        }
    }

    #[test]
    #[ignore]
    fn the_client_names_a_materials_shaders_real_data() {
        let exe = std::fs::read(std::env::var("LEVEL_GEN_CLIENT").expect("LEVEL_GEN_CLIENT names the client")).unwrap();
        let keep = std::path::PathBuf::from(std::env::var("LEVEL_GEN_SNAPSHOT").expect("LEVEL_GEN_SNAPSHOT names the started client"));
        let material = std::env::var("SHADER_MATERIAL").unwrap_or_else(|_| "Art/Textures/Environment/Woods/Clearfell/ForestWellInner01c.mat".into());
        let shipped: std::collections::HashSet<String> = std::env::var("SHADER_NAMES").unwrap_or_default().split(';').filter(|p| !p.is_empty()).flat_map(|p| std::fs::read_to_string(p).unwrap().lines().map(str::to_string).collect::<Vec<_>>()).collect();
        let (reader, index) = crate::parsers::real_source();
        let bundles = crate::bundles::extract::FileByFile::new(&index, Some(&reader), None);
        let read = |path: &str| bundles.read(path);
        let holds = |path: &str| bundles.holds(path);
        let list = |folder: &str| bundles.list(folder);
        let at = addresses_for(&exe).expect("a mapped client");
        let image = Image::parse(&exe).unwrap();
        let mut machine = Machine::load(&image, at, Source { read: &read, holds: &holds, list: &list }, &keep).unwrap();
        crate::shader::names::ready(&mut machine, crate::shader::names::CLIENT_1_0_0_5).unwrap();
        for rva in std::env::var("SHADER_WATCH").unwrap_or_default().split(',').filter(|v| !v.is_empty()) {
            machine.watch(u32::from_str_radix(rva.trim_start_matches("0x"), 16).unwrap());
        }
        for read in std::env::var("SHADER_WATCH_READS").unwrap_or_default().split(';').filter(|v| !v.is_empty()) {
            let parts: Vec<&str> = read.split(':').collect();
            let path = parts[1].split(',').filter(|v| !v.is_empty()).map(|v| u64::from_str_radix(v.trim_start_matches("0x"), 16).unwrap()).collect();
            machine.client.watch_reads.push((parts[0].parse().unwrap(), path, usize::from_str_radix(parts[2], 16).unwrap()));
        }
        let attributes = ["Metadata/EngineGraphs/attrib_uv2.fxgraph", "Metadata/EngineGraphs/attrib_color.fxgraph", "Metadata/EngineGraphs/attrib_group_id.fxgraph"];
        let mut found = 0;
        let mut materials: Vec<String> = std::env::var("SHADER_MATERIALS").map(|p| std::fs::read_to_string(p).unwrap().lines().map(str::to_string).collect()).unwrap_or_else(|_| vec![material.clone()]);
        if let Ok(tiles) = std::env::var("SHADER_TILES") {
            let mut from_tiles = std::collections::BTreeSet::new();
            for tile in std::fs::read_to_string(tiles).unwrap().lines() {
                let Ok(header) = crate::parsers::tdt::read_tile(tile, &read) else { continue };
                for tgt in header.tgts.iter().chain(&header.pieces).filter(|p| !p.is_empty()) {
                    let Some(text) = read(tgt) else { continue };
                    let Ok(file) = crate::parsers::text_formats::tgt::parse(&crate::parsers::utils::decode_text_lossy(&text)) else { continue };
                    match file.section {
                        crate::parsers::text_formats::tgt::Section::V1(v1) => from_tiles.extend(v1.normal_materials.into_iter().map(|m| m.mat_file)),
                        crate::parsers::text_formats::tgt::Section::V3(v3) => from_tiles.extend(v3.normal_materials),
                    }
                }
            }
            println!("{} materials on the tiles", from_tiles.len());
            materials = from_tiles.into_iter().collect();
        }
        let masks: Vec<u32> = std::env::var("SHADER_MASKS").unwrap_or_else(|_| "0,1,2,3,4,5,6,7".into()).split(',').map(|v| v.parse().unwrap()).collect();
        let clock = std::time::Instant::now();
        if std::env::var("SHADER_PARENTS").is_ok() {
            for material in &materials {
                let parents: Vec<String> = read(material).and_then(|b| {
                    let text = crate::parsers::utils::decode_text_lossy(&b);
                    let json: serde_json::Value = serde_json::from_str(&text[text.find('{')?..]).ok()?;
                    Some(json["graphinstances"].as_array()?.iter().filter_map(|g| g["parent"].as_str().map(|p| p.rsplit('/').next().unwrap_or(p).to_string())).collect())
                }).unwrap_or_default();
                println!("parents {material} {}", parents.join(" "));
            }
            return;
        }
        for material in &materials {
            for &mask in &masks {
                let entity: u64 = std::env::var("SHADER_PASS").map(|v| v.parse().unwrap()).unwrap_or(0);
                let listed = std::env::var("SHADER_LIST").ok().map(|l| l.split(',').map(|g| if g == "{m}" { material.clone() } else { g.to_string() }).collect::<Vec<_>>());
                let mut paths = match (std::env::var("SHADER_KIND").as_deref(), &listed) {
                    (_, Some(list)) => list.iter().map(String::as_str).collect(),
                    (Ok("terrain"), _) => vec!["Metadata/EngineGraphs/base.fxgraph", "Metadata/EngineGraphs/terrain.fxgraph", material.as_str()],
                    _ => vec!["Metadata/EngineGraphs/base.fxgraph", "Metadata/EngineGraphs/fixed.fxgraph", "Metadata/EngineGraphs/doodad.fxgraph", material.as_str()],
                };
                paths.extend(attributes.iter().enumerate().filter(|(i, _)| mask & (1 << i) != 0).map(|(_, p)| *p));
                let after = std::env::var("SHADER_AFTER").unwrap_or_default();
                paths.extend(after.split(',').filter(|g| !g.is_empty()));
                let names = compile_names(&mut machine, &paths, entity);
                let hits: Vec<&String> = names.iter().filter(|n| n.split_once(':').is_some_and(|(_, n)| shipped.contains(n))).collect();
                found += hits.len();
                println!("{material} attributes {mask:03b}: {names:?} shipped {hits:?} at {:?}", clock.elapsed());
            }
        }
        let mut tally: std::collections::BTreeMap<u32, usize> = Default::default();
        for (rva, _, _) in &machine.client.watched {
            *tally.entry(*rva).or_default() += 1;
        }
        println!("watched {tally:x?}");
        if let Ok(dump) = std::env::var("SHADER_WATCH_DUMP") {
            let hex = |b: &[u8]| b.chunks(8).map(|c| c.iter().rev().map(|x| format!("{x:02x}")).collect::<String>()).collect::<Vec<_>>().join(" ");
            let text = |b: &[u8]| b.iter().map(|&c| if c.is_ascii_graphic() || c == b' ' { c as char } else { '.' }).collect::<String>();
            std::fs::write(dump, machine.client.watched.iter().zip(&machine.client.seen).map(|((rva, args, rsp), seen)| format!("{rva:x} {args:x?} rsp {rsp:x}\n{}", seen.iter().map(|(at, b)| format!("  {at:x}: {} |{}|\n", hex(b), text(b))).collect::<String>())).collect::<String>()).unwrap();
        }
        if let Ok(find) = std::env::var("SHADER_FIND") {
            let heap = machine.heap();
            let mut buf = vec![0u8; 1 << 24];
            let scan = |machine: &crate::level_gen::client::Machine, buf: &mut Vec<u8>, needles: &[Vec<u8>]| {
                let mut hits = Vec::new();
                let mut at = heap.start;
                while at < heap.end {
                    let n = ((heap.end - at) as usize).min(buf.len());
                    if machine.cpu.load(at, &mut buf[..n]).is_ok() {
                        for needle in needles {
                            let mut from = 0;
                            while let Some(i) = buf[from..n].windows(needle.len()).position(|w| w == needle.as_slice()) {
                                hits.push((at + (from + i) as u64, needle.clone()));
                                from += i + 1;
                            }
                        }
                    }
                    at += n as u64 - 64;
                    if n < buf.len() {
                        break;
                    }
                }
                hits.sort();
                hits.dedup();
                hits
            };
            for word in find.split(',') {
                let wide: Vec<u8> = word.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
                let found = scan(&machine, &mut buf, &[word.as_bytes().to_vec(), wide]);
                println!("find {word}: {:x?}", found.iter().map(|h| h.0).collect::<Vec<_>>());
                let pointers: Vec<Vec<u8>> = found.iter().map(|h| h.0.to_le_bytes().to_vec()).collect();
                if !pointers.is_empty() {
                    let refs = scan(&machine, &mut buf, &pointers);
                    println!("  pointed at from {:x?}", refs.iter().map(|h| (h.0, u64::from_le_bytes(h.1.clone().try_into().unwrap()))).collect::<Vec<_>>());
                }
            }
        }
        for line in &machine.client.log {
            println!("log {line}");
        }
        println!("{found} names shipped");
    }
}
