//! The mob entity-texture pack formats: OptiFine's random entity textures, ETF's blinking
//! textures and the emissive overlays. One scan fills the engine's tables, with the emissive
//! overlays paired beside the random variants and blink frames outside `textures/`.

use horizon_client_render::pack_hooks::MobPackTextures;
use horizon_client_render::resource_source::ResourceSource;
use horizon_optifine::{blink::Blinks, emissive::Emissive, random_textures::RandomTextures};
use std::sync::Arc;

/// The enabled packs' random entity textures, blinks and emissive overlays for the mob renderer.
pub(super) fn scan(root: &ResourceSource) -> MobPackTextures {
    let random = RandomTextures::scan(root);
    let blinks = Blinks::scan(root, &random);
    let mut emissive = Emissive::scan(root, &random);
    emissive.pair_beside(root, blinks.files());
    MobPackTextures {
        random,
        blinks,
        emissive: Arc::new(emissive),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn pack(name: &str, files: &[(&str, &str)]) -> (ResourceSource, PathBuf) {
        let root =
            std::env::temp_dir().join(format!("horizon-mob-formats-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for (path, text) in files {
            let path: PathBuf = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        (ResourceSource::directory(root.clone()), root)
    }

    #[test]
    fn scan_collects_random_variants_blinks_and_emissive_together() {
        let (root, dir) = pack(
            "together",
            &[
                (
                    "assets/minecraft/optifine/random/entity/zombie/zombie.properties",
                    "textures.1=2\n",
                ),
                (
                    "assets/minecraft/optifine/random/entity/zombie/zombie2.png",
                    "",
                ),
                ("assets/minecraft/textures/entity/zombie/zombie.png", ""),
                (
                    "assets/minecraft/textures/entity/zombie/zombie_blink.png",
                    "",
                ),
                ("assets/minecraft/textures/entity/zombie/zombie_e.png", ""),
            ],
        );
        let tables = scan(&root);
        let entry = tables.random.get("entity/zombie/zombie").unwrap();
        assert_eq!(
            entry.texture(2),
            Some("minecraft:optifine/random/entity/zombie/zombie2")
        );
        let blink = tables.blinks.get("entity/zombie/zombie").unwrap();
        assert_eq!(blink.shut, "entity/zombie/zombie_blink");
        assert_eq!(
            tables.emissive.overlay("entity/zombie/zombie"),
            Some("entity/zombie/zombie_e")
        );
        let _ = fs::remove_dir_all(dir);
    }
}
