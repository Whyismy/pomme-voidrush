//! Shared pieces for container screens (survival inventory, crafting table,
//! furnace): the panel and per-frame slot drawing. What the mouse does over
//! the slots is [`super::container_mouse`]'s.

use azalea_inventory::ItemStack;

use super::common::{
    FONT_SIZE, SLOT_LABEL_COLOR, SLOT_SIZE, SLOT_STRIDE, WHITE, push_gradient_overlay,
    push_item_icon,
};
use super::container_mouse::{DragPreview, SlotLayout, Widget};
use crate::renderer::pipelines::menu_overlay::{MenuElement, SpriteId, TooltipLine};

/// Where a container screen's frame put things.
#[derive(Default)]
pub struct ContainerResult {
    /// For the mouse; a lectern's book has no slots to click.
    pub layout: Option<SlotLayout>,
    /// Slot under the cursor this frame, for keys, bundles and tooltips.
    pub hovered: Option<u16>,
}

impl ContainerResult {
    /// A panel with nothing on it to click.
    pub fn bare(panel: &Panel) -> Self {
        Self {
            layout: Some(SlotLayout {
                panel: panel.rect(),
                ..SlotLayout::default()
            }),
            hovered: None,
        }
    }

    /// The screen's panel, where its slots are on a part of it.
    pub fn on_panel(mut self, panel: &Panel) -> Self {
        if let Some(layout) = &mut self.layout {
            layout.panel = panel.rect();
        }
        self
    }

    /// A part of the screen that takes presses, at a pixel rectangle.
    pub fn add_widget(&mut self, rect: [f32; 4], widget: Widget) {
        if let Some(layout) = &mut self.layout {
            layout.widgets.push((rect, widget));
        }
    }
}

/// Input for a container screen this frame.
#[derive(Default)]
pub struct ContainerInput {
    pub left_pressed: bool,
    pub left_held: bool,
    /// What a drag over the slots shows in them.
    pub preview: Option<DragPreview>,
}

/// The centered container panel's placement on screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Panel {
    pub scale: f32,
    pub ox: f32,
    pub oy: f32,
    pub w: f32,
    pub h: f32,
    /// The screen and GUI scale it sits in, for tooltips.
    pub screen: (f32, f32),
    pub gs: f32,
}

impl Panel {
    /// A panel of `w` by `h` GUI units in the middle of the screen.
    pub fn centered(screen: (f32, f32), gs: f32, (w, h): (f32, f32)) -> Self {
        let scale = panel_scale(screen.0, screen.1, gs, w, h);
        let (w, h) = (w * scale, h * scale);
        Self {
            scale,
            ox: (screen.0 - w) / 2.0,
            oy: (screen.1 - h) / 2.0,
            w,
            h,
            screen,
            gs,
        }
    }

    pub(super) fn rect(&self) -> [f32; 4] {
        [self.ox, self.oy, self.w, self.h]
    }

    /// A rectangle in GUI units, in pixels.
    pub fn pixels(&self, [x, y, w, h]: [f32; 4]) -> [f32; 4] {
        [
            self.ox + x * self.scale,
            self.oy + y * self.scale,
            w * self.scale,
            h * self.scale,
        ]
    }

    /// A dark, unshadowed menu label at GUI-unit position.
    pub fn label(&self, elements: &mut Vec<MenuElement>, x: f32, y: f32, text: &str) {
        elements.push(MenuElement::TextFlat {
            x: self.ox + x * self.scale,
            y: self.oy + y * self.scale,
            text: text.into(),
            scale: FONT_SIZE * self.scale,
            color: SLOT_LABEL_COLOR,
        });
    }

    /// An untinted sprite at a GUI-unit rectangle.
    pub fn image(
        &self,
        elements: &mut Vec<MenuElement>,
        sprite: SpriteId,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    ) {
        elements.push(MenuElement::Image {
            x: self.ox + x * self.scale,
            y: self.oy + y * self.scale,
            w: w * self.scale,
            h: h * self.scale,
            sprite,
            tint: WHITE,
        });
    }
}

/// The GUI scale a `panel_w`×`panel_h` panel draws at: `gs`, shrunk to fit.
pub fn panel_scale(screen_w: f32, screen_h: f32, gs: f32, panel_w: f32, panel_h: f32) -> f32 {
    gs.min(screen_w / panel_w).min(screen_h / panel_h)
}

/// Vanilla `Screen.extractTransparentBackground`, the dimming behind in-game
/// screens.
pub fn push_transparent_background(elements: &mut Vec<MenuElement>, screen_w: f32, screen_h: f32) {
    push_gradient_overlay(
        elements,
        screen_w,
        screen_h,
        crate::ui::text::argb32(0xC010_1010),
        crate::ui::text::argb32(0xD010_1010),
    );
}

/// The dimmed backdrop and the centered panel placement for a `panel_w` x
/// `panel_h` (GUI units) container, without a background sprite.
pub fn push_backdrop(
    elements: &mut Vec<MenuElement>,
    screen_w: f32,
    screen_h: f32,
    gs: f32,
    panel_w: f32,
    panel_h: f32,
) -> Panel {
    push_transparent_background(elements, screen_w, screen_h);
    Panel::centered((screen_w, screen_h), gs, (panel_w, panel_h))
}

/// The tooltip of a stack, whatever screen it is on.
pub fn stack_tooltip(stack: &ItemStack, advanced: bool) -> Vec<TooltipLine> {
    use crate::ui::chat::{item_tooltip_lines, stack_tooltip_value};
    stack_tooltip_value(stack)
        .map_or_else(Vec::new, |value| item_tooltip_lines(&value, None, advanced))
}

/// The dimmed backdrop and the centered 176 x `panel_h` container background
/// sprite.
pub fn push_panel(
    elements: &mut Vec<MenuElement>,
    screen_w: f32,
    screen_h: f32,
    gs: f32,
    panel_h: f32,
    sprite: SpriteId,
) -> Panel {
    push_panel_offset(elements, screen_w, screen_h, gs, panel_h, sprite, 0.0)
}

/// Container panel with a horizontal GUI-unit offset from the normal centered
/// position. Vanilla recipe-book screens shift the main 176-wide panel by 77
/// GUI units when the book is open on a wide screen.
pub fn push_panel_offset(
    elements: &mut Vec<MenuElement>,
    screen_w: f32,
    screen_h: f32,
    gs: f32,
    panel_h: f32,
    sprite: SpriteId,
    x_offset: f32,
) -> Panel {
    let mut panel = push_backdrop(elements, screen_w, screen_h, gs, 176.0, panel_h);
    panel.ox += x_offset * panel.scale;
    panel.image(elements, sprite, 0.0, 0.0, 176.0, panel_h);
    panel
}

/// A sprite scissored to a sub-rectangle, both `[x, y, w, h]` in GUI units.
pub fn push_clipped_sprite(
    elements: &mut Vec<MenuElement>,
    panel: &Panel,
    sprite: SpriteId,
    rect: [f32; 4],
    clip: [f32; 4],
) {
    let s = panel.scale;
    elements.push(MenuElement::ScissorPush {
        x: panel.ox + clip[0] * s,
        y: panel.oy + clip[1] * s,
        w: clip[2] * s,
        h: clip[3] * s,
    });
    panel.image(elements, sprite, rect[0], rect[1], rect[2], rect[3]);
    elements.push(MenuElement::ScissorPop);
}

/// Per-frame slot drawing context: positions slots in GUI units, substitutes
/// the live drag preview, and notes where each is and which is hovered.
pub struct SlotCtx<'e> {
    elements: &'e mut Vec<MenuElement>,
    scale: f32,
    ox: f32,
    oy: f32,
    cursor: (f32, f32),
    preview: Option<&'e DragPreview>,
    layout: SlotLayout,
    hovered: Option<u16>,
    /// What the hovered slot shows, for its tooltip.
    hovered_item: Option<ItemStack>,
    screen: (f32, f32),
    gs: f32,
}

impl<'e> SlotCtx<'e> {
    pub fn new(
        elements: &'e mut Vec<MenuElement>,
        panel: &Panel,
        cursor: (f32, f32),
        input: &'e ContainerInput,
    ) -> Self {
        Self {
            elements,
            scale: panel.scale,
            ox: panel.ox,
            oy: panel.oy,
            cursor,
            preview: input.preview.as_ref(),
            layout: SlotLayout {
                panel: panel.rect(),
                ..SlotLayout::default()
            },
            hovered: None,
            hovered_item: None,
            screen: panel.screen,
            gs: panel.gs,
        }
    }

    /// Draws a slot at GUI-unit position (x, y), recording it as hovered when
    /// the cursor is over it.
    pub fn slot(&mut self, x: f32, y: f32, item: &ItemStack, empty: Option<SpriteId>, num: u16) {
        self.slot_with_owner(x, y, item, empty, num, true);
    }

    /// Vanilla's `fakeItem` path: the icon has no LivingEntity owner, so
    /// `minecraft:team` tint sources use their configured default.
    pub fn fake_slot(
        &mut self,
        x: f32,
        y: f32,
        item: &ItemStack,
        empty: Option<SpriteId>,
        num: u16,
    ) {
        self.slot_with_owner(x, y, item, empty, num, false);
    }

    fn slot_with_owner(
        &mut self,
        x: f32,
        y: f32,
        item: &ItemStack,
        empty: Option<SpriteId>,
        num: u16,
        use_player_team: bool,
    ) {
        let shown = self
            .preview
            .and_then(|preview| preview.slots.get(&num))
            .unwrap_or(item);
        let px = self.ox + x * self.scale;
        let py = self.oy + y * self.scale;
        let size = SLOT_SIZE * self.scale;
        self.layout.add_slot(num, px, py, self.scale);
        if super::common::push_slot_with_owner(
            self.elements,
            px,
            py,
            size,
            self.scale,
            self.cursor,
            shown,
            empty,
            use_player_team,
        ) && self.hovered.is_none()
        {
            self.hovered = Some(num);
            self.hovered_item = Some(shown.clone());
        }
    }

    /// The three main-inventory rows starting at GUI-unit `main_y` and the
    /// hotbar 58 below, reading container slots starting at the given bases.
    pub fn player_rows(
        &mut self,
        slots: &[ItemStack],
        main_base: u16,
        hotbar_base: u16,
        main_y: f32,
    ) {
        for row in 0..3u16 {
            for col in 0..9u16 {
                let num = main_base + row * 9 + col;
                let item = slots.get(num as usize).unwrap_or(&ItemStack::Empty);
                self.slot(
                    8.0 + col as f32 * SLOT_STRIDE,
                    main_y + row as f32 * SLOT_STRIDE,
                    item,
                    None,
                    num,
                );
            }
        }
        for col in 0..9u16 {
            let num = hotbar_base + col;
            let item = slots.get(num as usize).unwrap_or(&ItemStack::Empty);
            self.slot(
                8.0 + col as f32 * SLOT_STRIDE,
                main_y + 58.0,
                item,
                None,
                num,
            );
        }
    }

    /// Ends slot drawing: where it put things, and the stack that should ride
    /// the cursor (the un-distributed drag remainder while dragging).
    ///
    /// Vanilla `AbstractContainerScreen.renderTooltip`: with nothing carried,
    /// the hovered slot's stack shows its tooltip at the cursor.
    pub fn finish(self, cursor_item: &ItemStack) -> (ContainerResult, ItemStack) {
        self.finish_with(cursor_item, |_, stack| stack_tooltip(stack, false))
    }

    /// As [`Self::finish`], with `tooltip` for what is said of the stack in a
    /// slot. A bundle has a tooltip of its own (`bundle::push_hovered`).
    pub fn finish_with(
        self,
        cursor_item: &ItemStack,
        tooltip: impl FnOnce(u16, &ItemStack) -> Vec<TooltipLine>,
    ) -> (ContainerResult, ItemStack) {
        if cursor_item.is_empty()
            && let (Some(slot), Some(item)) = (self.hovered, &self.hovered_item)
            && item
                .as_present()
                .is_some_and(|data| !super::bundle::is_bundle(data))
        {
            let lines = tooltip(slot, item);
            if !lines.is_empty() {
                super::common::push_tooltip_lines(
                    self.elements,
                    self.cursor,
                    self.screen.0,
                    self.screen.1,
                    self.gs,
                    lines,
                );
            }
        }
        let shown = self
            .preview
            .map_or(cursor_item, |preview| &preview.carried)
            .clone();
        let result = ContainerResult {
            layout: Some(self.layout),
            hovered: self.hovered,
        };
        (result, shown)
    }
}

/// The carried stack rides the cursor, on top of everything.
pub fn push_cursor_stack(
    elements: &mut Vec<MenuElement>,
    cursor: (f32, f32),
    scale: f32,
    item: &ItemStack,
) {
    if let ItemStack::Present(data) = item {
        let size = SLOT_SIZE * scale;
        push_item_icon(
            elements,
            cursor.0 - size / 2.0,
            cursor.1 - size / 2.0,
            size,
            scale,
            data,
        );
    }
}
