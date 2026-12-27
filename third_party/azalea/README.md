# azalea, with what 26.3 added

Copies of three crates of [azalea](https://github.com/azalea-rs/azalea) (MIT, `LICENSE.md`), taken from the
commit the workspace root `Cargo.toml` pins and put in their place by its `[patch]` tables. azalea knows the
items, entities and sounds up to 26.2. On a 26.3 server the 121 items it lacks were empty slots, and cushions
and poplar boats did not exist.

What differs from azalea:

- `azalea-registry`: `BlockKind`, `ItemKind`, `EntityKind` and `SoundEvent` end with 26.3's additions, in
  26.3's order. Ids up to 26.2's last one keep their value. `pomme-protocol`'s native registry table appends
  the same names (`RegistryTable::native`), and a test in `pomme-client` checks that the two agree.
- `azalea-inventory`: the default components of those items (`default_components/generated.rs`), from the
  26.3 data generator's report. The items a loom takes for a pattern name the tag of their patterns in
  `ProvidesBannerPatterns`, and the default `Repairable`s that of their materials, where azalea's copy had
  entries listed or none. A stack also keeps its components as the server sent them (`slot.rs`,
  `DataComponentPatch::sent`), so what azalea's types leave out isn't lost on the way back to the server, and
  `with_component` leaves out what the item has anyway, as vanilla does. `get_component` doesn't fall back to
  the item's default for a component the stack takes away. `components/mod.rs` gains the saddle
  slot group, the bundle's and the spear's use animations, and the entity types of a hive's bees; block entity
  data names a block entity, and a bundle's contents know which of them the wheel has picked.
- `azalea-entity`: their sizes (`dimensions.rs`). `metadata.rs` and `plugin/`, which need the `bevy_ecs`
  feature nothing here uses, are left out.

After bumping the azalea dependency, copy the three crates again and redo the additions it still lacks.
