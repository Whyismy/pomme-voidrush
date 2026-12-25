use std::{
    any::Any,
    borrow::Cow,
    fmt::{self, Debug},
    io::{self, Cursor, Write},
    ops::{Deref, DerefMut},
    sync::{Arc, LazyLock},
};

use azalea_buf::{AzBuf, AzBufVar, BufReadError};
use azalea_core::codec_utils::is_default;
use azalea_registry::builtin::{DataComponentKind, ItemKind};
use indexmap::IndexMap;
use serde::{Serialize, ser::SerializeMap};

use crate::{
    components::{self, DataComponentUnion},
    default_components::get_default_component,
};

/// Either an item in an inventory or nothing.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum ItemStack {
    #[default]
    Empty,
    Present(ItemStackData),
}

impl ItemStack {
    /// Create a new [`ItemStack`] with the given number of [`ItemKind`]s.
    ///
    /// If item is air or the count isn't positive, then it'll be set to an
    /// empty `ItemStack`.
    pub fn new(item: ItemKind, count: i32) -> Self {
        let mut i = ItemStack::Present(ItemStackData::new(item, count));
        // set it to Empty if the item is air or if the count isn't positive
        i.update_empty();
        i
    }

    /// Check if the slot is ItemStack::Empty, if the count is <= 0, or if the
    /// item is air.
    ///
    /// This is the opposite of [`ItemStack::is_present`].
    pub fn is_empty(&self) -> bool {
        match self {
            ItemStack::Empty => true,
            ItemStack::Present(item) => item.is_empty(),
        }
    }
    /// Check if the slot is not ItemStack::Empty, if the count is > 0, and if
    /// the item is not air.
    ///
    /// This is the opposite of [`ItemStack::is_empty`].
    pub fn is_present(&self) -> bool {
        !self.is_empty()
    }

    /// Return the amount of the item in the slot, or 0 if the slot is empty.
    ///
    /// Note that it's possible for the count to be zero or negative when the
    /// slot is present.
    pub fn count(&self) -> i32 {
        match self {
            ItemStack::Empty => 0,
            ItemStack::Present(i) => i.count,
        }
    }

    /// Remove `count` items from this slot, returning the removed items.
    pub fn split(&mut self, count: u32) -> ItemStack {
        match self {
            ItemStack::Empty => ItemStack::Empty,
            ItemStack::Present(i) => {
                let returning = i.split(count);
                if i.is_empty() {
                    *self = ItemStack::Empty;
                }
                ItemStack::Present(returning)
            }
        }
    }

    /// Get the `kind` of the item in this slot, or [`ItemKind::Air`]
    pub fn kind(&self) -> ItemKind {
        match self {
            ItemStack::Empty => ItemKind::Air,
            ItemStack::Present(i) => i.kind,
        }
    }

    /// Update whether this slot is empty, based on the count.
    pub fn update_empty(&mut self) {
        if let ItemStack::Present(i) = self
            && i.is_empty()
        {
            *self = ItemStack::Empty;
        }
    }

    /// Convert this slot into an [`ItemStackData`], if it's present.
    pub fn as_present(&self) -> Option<&ItemStackData> {
        match self {
            ItemStack::Empty => None,
            ItemStack::Present(i) => Some(i),
        }
    }

    pub fn as_present_mut(&mut self) -> Option<&mut ItemStackData> {
        match self {
            ItemStack::Empty => None,
            ItemStack::Present(i) => Some(i),
        }
    }

    pub fn component_patch(&self) -> &DataComponentPatch {
        self.as_present()
            .map_or_else(|| &*EMPTY_DATA_COMPONENT_PATCH, |i| &i.component_patch)
    }

    /// Get the value of a data component for this item.
    ///
    /// This is used for things like getting the damage of an item, or seeing
    /// how much food it replenishes.
    pub fn get_component<'a, T: components::DataComponentTrait>(&'a self) -> Option<Cow<'a, T>> {
        self.as_present().and_then(|i| i.get_component::<T>())
    }

    /// The item with `component` set, or taken off it for `None`. A value the
    /// item has anyway isn't noted, nor is the lack of one it hasn't
    /// (`PatchedDataComponentMap.set` and `remove`).
    pub fn with_component<
        T: components::EncodableDataComponent + components::DataComponentTrait,
    >(
        mut self,
        component: impl Into<Option<T>>,
    ) -> Self {
        if let ItemStack::Present(i) = &mut self {
            let component: Option<T> = component.into();
            let is_default = match (&component, &get_default_component::<T>(i.kind)) {
                (Some(component), Some(default)) => {
                    components::EncodableDataComponent::eq(component, default)
                }
                (None, None) => true,
                _ => false,
            };
            if is_default {
                i.component_patch.forget(T::KIND);
            } else {
                let component: Option<DataComponentUnion> = component.map(|c| c.into());
                // SAFETY: the value was just made from a `T`.
                unsafe {
                    i.component_patch
                        .unchecked_insert_component(T::KIND, component)
                };
            }
        }
        self
    }
}
impl Serialize for ItemStack {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            ItemStack::Empty => serializer.serialize_unit(),
            ItemStack::Present(i) => i.serialize(serializer),
        }
    }
}

/// An item in an inventory, with a count and a set of data components.
///
/// Usually you want [`ItemStack`] or
/// [`ItemKind`](azalea_registry::builtin::ItemKind) instead.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ItemStackData {
    #[serde(rename = "id")]
    pub kind: ItemKind,
    /// The amount of the item in this slot.
    ///
    /// The count can be zero or negative, but this is rare.
    pub count: i32,
    /// The item's components that the server set to be different from the
    /// defaults.
    #[serde(rename = "components", skip_serializing_if = "is_default")]
    pub component_patch: DataComponentPatch,
}

impl ItemStackData {
    /// Create a new [`ItemStackData`] with the given number of [`ItemKind`]s.
    pub fn new(item: ItemKind, count: i32) -> Self {
        ItemStackData {
            count,
            kind: item,
            component_patch: Default::default(),
        }
    }

    /// Remove `count` items from this slot, returning the removed items.
    pub fn split(&mut self, count: u32) -> ItemStackData {
        let returning_count = i32::min(count as i32, self.count);
        let mut returning = self.clone();
        returning.count = returning_count;
        self.count -= returning_count;
        returning
    }

    /// Check if the count of the item is <= 0 or if the item is air.
    pub fn is_empty(&self) -> bool {
        self.count <= 0 || self.kind == ItemKind::Air
    }

    /// Whether this item is the same as another item, ignoring the count.
    ///
    /// ```
    /// # use azalea_inventory::ItemStackData;
    /// # use azalea_registry::builtin::ItemKind;
    /// let mut a = ItemStackData::from(ItemKind::Stone);
    /// let mut b = ItemStackData::new(ItemKind::Stone, 2);
    /// assert!(a.is_same_item_and_components(&b));
    ///
    /// b.kind = ItemKind::Dirt;
    /// assert!(!a.is_same_item_and_components(&b));
    /// ```
    pub fn is_same_item_and_components(&self, other: &ItemStackData) -> bool {
        self.kind == other.kind && self.component_patch == other.component_patch
    }

    /// Whether the item has every component `wanted` sets, with the value it
    /// has there (`DataComponentExactPredicate.test`).
    pub fn has_components(&self, wanted: &DataComponentPatch) -> bool {
        wanted.entries().all(|wanted| {
            let mut entries = self.component_patch.entries();
            match entries.find(|entry| entry.is_same_type(&wanted)) {
                Some(entry) => entry.says_the_same(&wanted),
                None => match (wanted.kind, wanted.typed) {
                    // SAFETY: it came out of its map by this kind.
                    (Some(kind), Some(Some(value))) => unsafe {
                        value.is_default_as(kind, self.kind)
                    },
                    _ => false,
                },
            }
        })
    }

    /// Get the value of a data component for this item.
    ///
    /// This is used for things like getting the damage of an item, or seeing
    /// how much food it replenishes.
    pub fn get_component<'a, T: components::DataComponentTrait>(&'a self) -> Option<Cow<'a, T>> {
        if let Some(c) = self.component_patch.get::<T>() {
            Some(Cow::Borrowed(c))
        } else if self.component_patch.removes(T::KIND) {
            None
        } else {
            get_default_component::<T>(self.kind).map(|c| Cow::Owned(c))
        }
    }
}

impl AzBuf for ItemStack {
    fn azalea_read(buf: &mut Cursor<&[u8]>) -> Result<Self, BufReadError> {
        let count = i32::azalea_read_var(buf)?;
        if count <= 0 {
            Ok(ItemStack::Empty)
        } else {
            let kind = ItemKind::azalea_read(buf)?;
            let component_patch = DataComponentPatch::azalea_read(buf)?;
            Ok(ItemStack::from(ItemStackData {
                count,
                kind,
                component_patch,
            }))
        }
    }
    fn azalea_write(&self, buf: &mut impl Write) -> io::Result<()> {
        match self {
            ItemStack::Empty => 0_i32.azalea_write_var(buf)?,
            ItemStack::Present(i) => {
                i.count.azalea_write_var(buf)?;
                i.kind.azalea_write(buf)?;
                i.component_patch.azalea_write(buf)?;
            }
        };
        Ok(())
    }
}

impl From<ItemStackData> for ItemStack {
    fn from(item: ItemStackData) -> Self {
        if item.is_empty() {
            ItemStack::Empty
        } else {
            ItemStack::Present(item)
        }
    }
}
impl From<ItemKind> for ItemStack {
    fn from(item: ItemKind) -> Self {
        ItemStack::new(item, 1)
    }
}
impl From<(ItemKind, i32)> for ItemStack {
    fn from(item: (ItemKind, i32)) -> Self {
        ItemStack::new(item.0, item.1)
    }
}
impl From<ItemKind> for ItemStackData {
    fn from(item: ItemKind) -> Self {
        ItemStackData::new(item, 1)
    }
}
impl From<(ItemKind, i32)> for ItemStackData {
    fn from(item: (ItemKind, i32)) -> Self {
        ItemStackData::new(item.0, item.1)
    }
}

/// An update to an item's data components.
///
/// Note that in vanilla items come with their own set of default components,
/// and Azalea does not implement that yet.
#[derive(Default)]
pub struct DataComponentPatch {
    components: Box<Components>,
}

#[derive(Default)]
struct Components {
    typed: IndexMap<DataComponentKind, Option<DataComponentUnion>>,
    sent: Option<Arc<Sent>>,
}

impl Deref for Components {
    type Target = IndexMap<DataComponentKind, Option<DataComponentUnion>>;

    fn deref(&self) -> &Self::Target {
        &self.typed
    }
}

impl DerefMut for Components {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.typed
    }
}

/// A component the way the server sent it, whether or not
/// [`DataComponentUnion`] can hold all of what it says.
#[derive(Clone, Debug)]
pub struct SentComponent {
    /// The component type as the server's version numbers it.
    pub id: u32,
    /// The value as that version lays it out, or `None` for a component taken
    /// off the item.
    pub value: Option<Box<[u8]>>,
    /// The type as azalea knows it, if it does.
    pub kind: Option<DataComponentKind>,
}

/// The version a stack was sent in.
#[derive(Clone, Copy, Debug)]
pub struct SentIn {
    pub protocol: i32,
    /// Whether two values of the component type with an id say the same,
    /// though their bytes differ: a map's entries come in any order.
    pub same_value: fn(i32, u32, &[u8], &[u8]) -> bool,
}

/// The components of one stack as the server sent them.
#[derive(Debug)]
struct Sent {
    version: SentIn,
    components: Box<[SentComponent]>,
}

/// What a patch says of one component type.
struct Entry<'a> {
    kind: Option<DataComponentKind>,
    sent: Option<(SentIn, &'a SentComponent)>,
    typed: Option<&'a Option<DataComponentUnion>>,
}

impl Entry<'_> {
    fn is_same_type(&self, other: &Self) -> bool {
        match (self.kind, other.kind) {
            (Some(kind), Some(other)) => kind == other,
            (None, None) => {
                self.sent.map(|(_, sent)| sent.id) == other.sent.map(|(_, sent)| sent.id)
            }
            _ => false,
        }
    }

    /// Whether both say the same of the type they have in common.
    fn says_the_same(&self, other: &Self) -> bool {
        if let (Some((version, sent)), Some((other_version, other))) = (self.sent, other.sent)
            && version.protocol == other_version.protocol
        {
            return match (&sent.value, &other.value) {
                (Some(value), Some(other)) => {
                    value == other || (version.same_value)(version.protocol, sent.id, value, other)
                }
                (None, None) => true,
                _ => false,
            };
        }
        match (self.kind, self.typed, other.typed) {
            (Some(kind), Some(Some(value)), Some(Some(other))) => {
                // SAFETY: both came out of their maps by this kind.
                unsafe { value.eq_as(other, kind) }
            }
            (_, Some(None), Some(None)) => true,
            _ => false,
        }
    }
}

static EMPTY_DATA_COMPONENT_PATCH: LazyLock<DataComponentPatch> =
    LazyLock::new(DataComponentPatch::default);

impl DataComponentPatch {
    /// Returns the value of the component in the generic argument for this
    /// item.
    ///
    /// ```
    /// # use azalea_inventory::{ItemStackData, DataComponentPatch, components};
    /// # use azalea_registry::builtin::ItemKind;
    /// # fn example(item: &ItemStackData) -> Option<()> {
    /// let item_nutrition = item.component_patch.get::<components::Food>()?.nutrition;
    /// # Some(())
    /// # }
    /// ```
    pub fn get<T: components::DataComponentTrait>(&self) -> Option<&T> {
        let component = self.get_kind(T::KIND)?;
        let component_any = component as &dyn Any;
        component_any.downcast_ref::<T>()
    }

    pub fn get_kind(
        &self,
        kind: DataComponentKind,
    ) -> Option<&dyn components::EncodableDataComponent> {
        self.components.get(&kind).and_then(|c| {
            c.as_ref().map(|c| {
                // SAFETY: we just got the component from the map, so it must be the correct
                // kind
                unsafe { c.as_kind(kind) }
            })
        })
    }

    /// Returns whether the component in the generic argument is present for
    /// this item.
    ///
    /// ```
    /// # use azalea_inventory::{ItemStackData, DataComponentPatch, components};
    /// # use azalea_registry::builtin::ItemKind;
    /// # let item = ItemStackData::from(ItemKind::Stone);
    /// let is_edible = item.component_patch.has::<components::Food>();
    /// # assert!(!is_edible);
    /// ```
    pub fn has<T: components::DataComponentTrait>(&self) -> bool {
        self.has_kind(T::KIND)
    }

    pub fn has_kind(&self, kind: DataComponentKind) -> bool {
        self.get_kind(kind).is_some()
    }

    /// Whether the item goes without a component it has by default.
    pub fn removes(&self, kind: DataComponentKind) -> bool {
        matches!(self.components.get(&kind), Some(None))
    }

    pub fn iter<'a>(
        &'a self,
    ) -> impl Iterator<
        Item = (
            DataComponentKind,
            Option<&'a dyn components::EncodableDataComponent>,
        ),
    > + 'a {
        self.components.iter().map(|(&kind, component)| {
            component.as_ref().map_or_else(
                || (kind, None),
                |c| (kind, unsafe { Some(c.as_kind(kind)) }),
            )
        })
    }

    /// The components a server that speaks `protocol` sent, as it sent them.
    /// One replaced since isn't among them.
    pub fn sent(&self, protocol: i32) -> &[SentComponent] {
        match &self.components.sent {
            Some(sent) if sent.version.protocol == protocol => &sent.components,
            _ => &[],
        }
    }

    /// Keeps `components` as a server sent them. Inserting a component of
    /// one's kind afterwards takes its place.
    pub fn set_sent(&mut self, version: SentIn, components: Vec<SentComponent>) {
        self.components.sent = (!components.is_empty()).then(|| {
            Arc::new(Sent {
                version,
                components: components.into(),
            })
        });
    }

    /// Lets go of what was sent of `kind`.
    fn forget_sent(&mut self, kind: DataComponentKind) {
        if let Some(sent) = &self.components.sent
            && sent.components.iter().any(|sent| sent.kind == Some(kind))
        {
            let version = sent.version;
            let mut kept = sent.components.to_vec();
            kept.retain(|sent| sent.kind != Some(kind));
            self.set_sent(version, kept);
        }
    }

    /// Lets go of what this patch says of `kind`, so the item is as it comes
    /// in that respect.
    fn forget(&mut self, kind: DataComponentKind) {
        self.forget_sent(kind);
        if let Some(Some(mut value)) = self.components.shift_remove(&kind) {
            // SAFETY: it came out of the map by this kind.
            unsafe { value.drop_as(kind) };
        }
    }

    fn entries(&self) -> impl Iterator<Item = Entry<'_>> {
        let sent = self.components.sent.iter().flat_map(|sent| {
            let version = sent.version;
            sent.components.iter().map(move |sent| (version, sent))
        });
        let is_sent = |kind| sent.clone().any(|(_, sent)| sent.kind == Some(kind));
        let typed_only = self
            .components
            .iter()
            .filter(|(kind, _)| !is_sent(**kind))
            .map(|(kind, typed)| Entry {
                kind: Some(*kind),
                sent: None,
                typed: Some(typed),
            })
            .collect::<Vec<_>>();
        sent.map(|(version, sent)| Entry {
            kind: sent.kind,
            sent: Some((version, sent)),
            typed: sent.kind.and_then(|kind| self.components.get(&kind)),
        })
        .chain(typed_only)
    }

    /// Insert a new component into this patch, or mark a component as removed.
    ///
    /// # Safety
    /// The [`DataComponentUnion`] must be of the correct kind.
    pub unsafe fn unchecked_insert_component(
        &mut self,
        kind: DataComponentKind,
        value: Option<DataComponentUnion>,
    ) {
        self.forget_sent(kind);
        let existing = self.components.insert(kind, value);
        if let Some(Some(mut existing)) = existing {
            // SAFETY: we just got it from self.components, so it must already be the
            // correct type
            unsafe { existing.drop_as(kind) };
        }
    }
}

impl Drop for DataComponentPatch {
    fn drop(&mut self) {
        // the component values are ManuallyDrop since they're in a union
        for (kind, component) in self.components.iter_mut() {
            if let Some(component) = component {
                // SAFETY: we got the kind and component from the map
                unsafe { component.drop_as(*kind) };
            }
        }
    }
}

impl AzBuf for DataComponentPatch {
    fn azalea_read(buf: &mut Cursor<&[u8]>) -> Result<Self, BufReadError> {
        let components_with_data_count = u32::azalea_read_var(buf)?;
        let components_without_data_count = u32::azalea_read_var(buf)?;

        if components_without_data_count == 0 && components_with_data_count == 0 {
            return Ok(DataComponentPatch::default());
        }

        let mut components = DataComponentPatch::default();

        for _ in 0..components_with_data_count {
            let component_kind = DataComponentKind::azalea_read(buf)?;
            let component_data = DataComponentUnion::azalea_read_as(component_kind, buf)?;
            // SAFETY: it must be of the correct type because we just read using
            // azalea_read_as
            unsafe { components.unchecked_insert_component(component_kind, Some(component_data)) };
        }

        for _ in 0..components_without_data_count {
            let component_kind = DataComponentKind::azalea_read(buf)?;
            // SAFETY: the value is None so the kind doesn't matter anyways
            unsafe { components.unchecked_insert_component(component_kind, None) };
        }

        Ok(components)
    }
    fn azalea_write(&self, buf: &mut impl Write) -> io::Result<()> {
        let mut components_with_data_count: u32 = 0;
        let mut components_without_data_count: u32 = 0;
        for component in self.components.values() {
            if component.is_some() {
                components_with_data_count += 1;
            } else {
                components_without_data_count += 1;
            }
        }

        components_with_data_count.azalea_write_var(buf)?;
        components_without_data_count.azalea_write_var(buf)?;

        let mut component_buf = Vec::new();
        for (kind, component) in self.components.iter() {
            if let Some(component) = component {
                kind.azalea_write(buf)?;

                component_buf.clear();
                // SAFETY: we got the component from the map and are passing in the same kind
                unsafe { component.azalea_write_as(*kind, &mut component_buf) }?;
                buf.write_all(&component_buf)?;
            }
        }

        for (kind, component) in self.components.iter() {
            if component.is_none() {
                kind.azalea_write(buf)?;
            }
        }

        Ok(())
    }
}

impl Clone for DataComponentPatch {
    fn clone(&self) -> Self {
        let mut components = IndexMap::with_capacity(self.components.len());
        for (kind, component) in self.components.iter() {
            components.insert(
                *kind,
                component.as_ref().map(|c| unsafe { c.clone_as(*kind) }),
            );
        }
        DataComponentPatch {
            components: Box::new(Components {
                typed: components,
                sent: self.components.sent.clone(),
            }),
        }
    }
}
impl Debug for DataComponentPatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.components.keys()).finish()
    }
}
impl PartialEq for DataComponentPatch {
    fn eq(&self, other: &Self) -> bool {
        self.entries().count() == other.entries().count()
            && self.entries().all(|entry| {
                other
                    .entries()
                    .any(|other| entry.is_same_type(&other) && entry.says_the_same(&other))
            })
    }
}

impl Serialize for DataComponentPatch {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let mut s = serializer.serialize_map(Some(self.components.len()))?;
        for (kind, component) in self.components.iter() {
            if let Some(component) = component {
                unsafe { component.serialize_entry_as(&mut s, *kind) }?;
            } else {
                #[derive(Serialize)]
                struct EmptyComponent;
                s.serialize_entry(&format!("!{kind}"), &EmptyComponent)?;
            }
        }
        s.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::{Damage, MapId};

    #[test]
    fn test_get_component() {
        let item = ItemStack::from(ItemKind::Map).with_component(MapId { id: 1 });
        let map_id = item.get_component::<MapId>().unwrap();
        assert_eq!(map_id.id, 1);
    }

    const VERSION: SentIn = SentIn {
        protocol: 776,
        // As a map of one-byte entries would.
        same_value: |_, _, a, b| {
            let sorted = |value: &[u8]| {
                let mut value = value.to_vec();
                value.sort();
                value
            };
            sorted(a) == sorted(b)
        },
    };

    fn sent(id: u32, value: &[u8], kind: Option<DataComponentKind>) -> SentComponent {
        SentComponent {
            id,
            value: Some(value.into()),
            kind,
        }
    }

    fn stack(components: Vec<SentComponent>) -> ItemStack {
        let mut stack = ItemStack::from(ItemKind::Map).with_component(MapId { id: 1 });
        let data = stack.as_present_mut().unwrap();
        data.component_patch.set_sent(VERSION, components);
        stack
    }

    #[test]
    fn what_was_sent_decides_what_is_the_same() {
        let map = |value: &[u8]| sent(46, value, Some(DataComponentKind::MapId));
        assert_eq!(stack(vec![map(&[1, 2])]), stack(vec![map(&[1, 2])]));
        // Written in another order, saying the same.
        assert_eq!(stack(vec![map(&[1, 2])]), stack(vec![map(&[2, 1])]));
        assert_ne!(stack(vec![map(&[1, 2])]), stack(vec![map(&[1, 3])]));
        // Made here, so only its value can tell.
        assert_eq!(stack(vec![map(&[1])]), stack(vec![]));
        // One azalea has no type for, and one it couldn't read.
        let waxed = || sent(114, &[], None);
        let lock = |value| sent(80, value, Some(DataComponentKind::Lock));
        assert_eq!(stack(vec![waxed()]), stack(vec![waxed()]));
        assert_ne!(stack(vec![waxed()]), stack(vec![]));
        assert_eq!(stack(vec![lock(&[1])]), stack(vec![lock(&[1])]));
        assert_ne!(stack(vec![lock(&[1])]), stack(vec![lock(&[2])]));
        assert_ne!(stack(vec![lock(&[1])]), stack(vec![waxed()]));
    }

    #[test]
    fn a_component_set_here_takes_the_place_of_the_one_sent() {
        let ids = |stack: &ItemStack| -> Vec<u32> {
            let sent = stack.component_patch().sent(776);
            sent.iter().map(|sent| sent.id).collect()
        };
        let stack = stack(vec![
            sent(46, &[1], Some(DataComponentKind::MapId)),
            sent(114, &[], None),
        ]);
        assert_eq!(ids(&stack), [46, 114]);
        assert!(stack.component_patch().sent(777).is_empty());
        let stack = stack.with_component(Damage { amount: 3 });
        assert_eq!(ids(&stack), [46, 114]);
        let stack = stack.with_component(MapId { id: 2 });
        assert_eq!(ids(&stack), [114]);
        assert_eq!(ids(&stack.clone()), [114]);
    }

    #[test]
    fn what_a_trade_wants_can_be_what_an_item_comes_with() {
        let pickaxe = ItemStack::from(ItemKind::IronPickaxe);
        let used = pickaxe.clone().with_component(Damage { amount: 3 });
        let wants = |damage: Option<i32>| {
            let mut patch = DataComponentPatch::default();
            let damage = damage.map(|amount| Damage { amount }.into());
            // SAFETY: a damage is inserted as one.
            unsafe { patch.unchecked_insert_component(DataComponentKind::Damage, damage) };
            patch
        };
        let has = |stack: &ItemStack, wanted| stack.as_present().unwrap().has_components(&wanted);
        assert!(has(&pickaxe, DataComponentPatch::default()));
        assert!(has(&pickaxe, wants(Some(0))));
        assert!(!has(&pickaxe, wants(Some(3))));
        assert!(has(&used, wants(Some(3))));
        assert!(!has(&used, wants(Some(0))));
        assert!(!has(&ItemStack::from(ItemKind::Map), wants(Some(0))));
    }

    #[test]
    fn what_an_item_has_anyway_is_not_noted() {
        let pickaxe = ItemStack::from(ItemKind::IronPickaxe);
        let used = pickaxe.clone().with_component(Damage { amount: 3 });
        assert_ne!(used, pickaxe);
        assert_eq!(used.with_component(Damage { amount: 0 }), pickaxe);
        // Taking off a component the item comes with is something to say.
        let bare = pickaxe.clone().with_component::<Damage>(None);
        assert_eq!(bare.component_patch().iter().count(), 1);
        let still = pickaxe.clone().with_component::<MapId>(None);
        assert_eq!(still, pickaxe);
    }
}
