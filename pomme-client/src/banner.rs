//! Banner patterns: the server's `banner_pattern` registry, which a stack's
//! `banner_patterns` component points into, and the dye colours its layers
//! are tinted with, so items can draw a banner's pattern layers.

use std::sync::{PoisonError, RwLock};

use azalea_core::registry_holder::RegistryHolder;
use azalea_inventory::ItemStackData;
use azalea_inventory::components::BannerPatterns;
use azalea_registry::DataRegistry;
use azalea_registry::identifier::Identifier;

/// Each pattern's `asset_id`, by protocol id.
static PATTERNS: RwLock<Vec<String>> = RwLock::new(Vec::new());

/// The `banner_pattern` registry's tags: each tag's patterns, by protocol
/// id, in the tag's order.
static PATTERN_TAGS: RwLock<Vec<(String, Vec<usize>)>> = RwLock::new(Vec::new());

/// The patterns a loom offers with no pattern item in it
/// (`BannerPatternTags.NO_ITEM_REQUIRED`).
const NO_ITEM_REQUIRED: &str = "minecraft:no_item_required";

/// Keeps the pattern tags the server synced.
pub fn set_tags(tags: impl IntoIterator<Item = (String, Vec<usize>)>) {
    *PATTERN_TAGS.write().unwrap_or_else(PoisonError::into_inner) = tags.into_iter().collect();
}

/// The patterns of tag `tag`, each as its protocol id and its asset (bare
/// of `minecraft:`), in the tag's order.
fn tagged_patterns(tag: &str) -> Vec<(usize, String)> {
    let tags = PATTERN_TAGS.read().unwrap_or_else(PoisonError::into_inner);
    let names = PATTERNS.read().unwrap_or_else(PoisonError::into_inner);
    tags.iter()
        .find(|(name, _)| name == tag)
        .map(|(_, patterns)| {
            patterns
                .iter()
                .filter_map(|id| Some((*id, path_of(names.get(*id)?).to_owned())))
                .collect()
        })
        .unwrap_or_default()
}

/// Vanilla `LoomMenu.getSelectablePatterns`: with no pattern item, the
/// patterns that need none; with one, those its `provides_banner_patterns`
/// lists, by a tag or one by one.
pub fn selectable_patterns(pattern_item: Option<&ItemStackData>) -> Vec<(usize, String)> {
    use azalea_inventory::components::ProvidesBannerPatterns;
    use azalea_registry::HolderSet;
    let Some(item) = pattern_item else {
        return tagged_patterns(NO_ITEM_REQUIRED);
    };
    match item
        .get_component::<ProvidesBannerPatterns>()
        .map(|provides| provides.key.clone())
    {
        Some(HolderSet::Named { key, .. }) => tagged_patterns(&key.to_string()),
        Some(HolderSet::Direct { contents }) => {
            let names = PATTERNS.read().unwrap_or_else(PoisonError::into_inner);
            let listed = contents.iter().filter_map(|pattern| {
                let id = pattern.protocol_id() as usize;
                Some((id, path_of(names.get(id)?).to_owned()))
            });
            listed.collect()
        }
        None => Vec::new(),
    }
}

/// A banner's pattern layers as a loom's preview draws them: each layer's
/// asset (bare of `minecraft:`) and colour.
pub fn preview_layers(patterns: &BannerPatterns) -> Vec<(String, u32)> {
    let names = PATTERNS.read().unwrap_or_else(PoisonError::into_inner);
    patterns
        .patterns
        .iter()
        .filter_map(|layer| {
            let asset = pattern_asset(&names, layer.pattern)?;
            Some((path_of(asset).to_owned(), dye_rgb(layer.color)))
        })
        .collect()
}

/// Keeps the pattern registry from the registries the server synced.
pub fn set_from_registries(holder: &RegistryHolder) {
    let patterns = holder
        .extra
        .get(&Identifier::new("minecraft:banner_pattern"))
        .map(|registry| {
            registry
                .map
                .iter()
                .map(|(id, element)| {
                    element
                        .string("asset_id")
                        .map_or_else(|| id.to_string(), |asset| asset.to_str().into_owned())
                })
                .collect()
        })
        .unwrap_or_default();
    *PATTERNS.write().unwrap_or_else(PoisonError::into_inner) = patterns;
}

/// Vanilla `DyeColor.getTextureDiffuseColor`, by dye id.
pub fn dye_rgb(dye: i32) -> u32 {
    const COLORS: [u32; 16] = [
        0xF9FFFE, 0xF9801D, 0xC74EBD, 0x3AB3DA, 0xFED83D, 0x80C71F, 0xF38BAA, 0x474F52, 0x9D9D97,
        0x169C9C, 0x8932B8, 0x3C44AA, 0x835432, 0x5E7C16, 0xB02E26, 0x1D1D21,
    ];
    COLORS
        .get(usize::try_from(dye).unwrap_or(0))
        .copied()
        .unwrap_or(COLORS[0])
}

/// A dye's colour by name (a banner item's `color`), vanilla's diffuse.
pub fn dye_rgb_named(name: &str) -> u32 {
    const NAMES: [&str; 16] = [
        "white",
        "orange",
        "magenta",
        "light_blue",
        "yellow",
        "lime",
        "pink",
        "gray",
        "light_gray",
        "cyan",
        "purple",
        "blue",
        "brown",
        "green",
        "red",
        "black",
    ];
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    dye_rgb(NAMES.iter().position(|n| *n == name).unwrap_or(0) as i32)
}

/// A layer's pattern asset, by its registry id (azalea's plain id; the
/// wire's holder, one higher, is undone where stacks are read).
fn pattern_asset(names: &[String], pattern: i32) -> Option<&String> {
    names.get(usize::try_from(pattern).ok()?)
}

/// The suffix a stack's model key takes for its pattern layers (see
/// [`layers`]): each layer's pattern asset and colour, in order.
pub fn layers_suffix(patterns: &BannerPatterns) -> Option<String> {
    if patterns.patterns.is_empty() {
        return None;
    }
    let names = PATTERNS.read().unwrap_or_else(PoisonError::into_inner);
    let layers: Vec<String> = patterns
        .patterns
        .iter()
        .filter_map(|layer| {
            let asset = pattern_asset(&names, layer.pattern)?;
            Some(format!("{asset}={:06x}", dye_rgb(layer.color)))
        })
        .collect();
    (!layers.is_empty()).then(|| format!("~{}", layers.join(",")))
}

/// Marks a shield's layers in its key: they draw from `entity/shield/`.
const SHIELD_LAYERS: &str = "shield;";

/// The suffix a shield stack's model key takes (vanilla
/// `ShieldSpecialRenderer`): with a base colour or patterns, its plate draws
/// the base pattern in the base colour (white without one), then each
/// pattern layer, from the shield's own pattern textures.
pub fn shield_layers_suffix(
    base_color: Option<i32>,
    patterns: Option<&BannerPatterns>,
) -> Option<String> {
    let patterns = patterns.map_or(&[][..], |p| p.patterns.as_slice());
    if base_color.is_none() && patterns.is_empty() {
        return None;
    }
    let names = PATTERNS.read().unwrap_or_else(PoisonError::into_inner);
    let mut layers = vec![format!(
        "minecraft:base={:06x}",
        dye_rgb(base_color.unwrap_or(0))
    )];
    layers.extend(patterns.iter().filter_map(|layer| {
        let asset = pattern_asset(&names, layer.pattern)?;
        Some(format!("{asset}={:06x}", dye_rgb(layer.color)))
    }));
    Some(format!("~{SHIELD_LAYERS}{}", layers.join(",")))
}

/// Whether model key `key` carries a shield's layers
/// ([`shield_layers_suffix`]).
pub fn is_shield_key(key: &str) -> bool {
    key.split_once('~')
        .is_some_and(|(_, layers)| layers.starts_with(SHIELD_LAYERS))
}

/// A model key's pattern layers (see [`layers_suffix`] and
/// [`shield_layers_suffix`]): each layer's texture
/// (`entity/banner/<pattern>`, or `entity/shield/` for a shield, namespaced
/// outside `minecraft`) and colour.
pub fn layers(key: &str) -> impl Iterator<Item = (String, u32)> + '_ {
    let layers = key
        .split_once('~')
        .map(|(_, layers)| layers)
        .unwrap_or_default();
    let (folder, layers) = match layers.strip_prefix(SHIELD_LAYERS) {
        Some(layers) => ("shield", layers),
        None => ("banner", layers),
    };
    layers.split(',').filter_map(move |layer| {
        let (asset, color) = layer.split_once('=')?;
        let color = u32::from_str_radix(color, 16).ok()?;
        let texture = match asset.split_once(':') {
            Some(("minecraft", _)) | None => format!("entity/{folder}/{}", path_of(asset)),
            Some((namespace, path)) => format!("{namespace}:entity/{folder}/{path}"),
        };
        Some((texture, color))
    })
}

fn path_of(asset: &str) -> &str {
    asset.split_once(':').map_or(asset, |(_, path)| path)
}

/// The first of a key's layers for a banner hung on a wall: no pattern,
/// but a mark that the model is the wall banner's (`wall_banner`'s layers:
/// the standing one's bar and flag lower and back against the wall, and no
/// pole).
pub const WALL: &str = "wall";

/// Whether model key `key` is a wall banner's ([`WALL`]).
pub fn is_wall_key(key: &str) -> bool {
    key.split_once('~')
        .is_some_and(|(_, layers)| layers.split(',').next() == Some(WALL))
}

/// Marks among a key's layers for one half of a placed banner's model:
/// the flag, which sways, or the pole and bar it hangs from.
pub const FLAG: &str = "flag";
pub const POLE: &str = "pole";

/// Whether model key `key` carries `mark` ([`FLAG`], [`POLE`]).
pub fn has_mark(key: &str, mark: &str) -> bool {
    key.split_once('~')
        .is_some_and(|(_, layers)| layers.split(',').any(|layer| layer == mark))
}

/// A key without its pattern layers: the baked model it builds on.
pub fn base_key(key: &str) -> &str {
    key.split_once('~').map_or(key, |(base, _)| base)
}
