import com.mojang.blaze3d.platform.InputConstants;
import java.io.PrintWriter;
import java.lang.reflect.Constructor;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.lang.reflect.Proxy;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Random;
import java.util.concurrent.CompletableFuture;
import net.minecraft.client.GameNarrator;
import net.minecraft.client.InputType;
import net.minecraft.client.KeyMapping;
import net.minecraft.client.KeyboardHandler;
import net.minecraft.client.Minecraft;
import net.minecraft.client.Options;
import net.minecraft.client.StringSplitter;
import net.minecraft.client.gui.Font;
import net.minecraft.client.gui.Gui;
import net.minecraft.client.gui.screens.Screen;
import net.minecraft.client.gui.screens.inventory.AbstractContainerScreen;
import net.minecraft.client.gui.screens.inventory.CreativeModeInventoryScreen;
import net.minecraft.client.input.CharacterEvent;
import net.minecraft.client.input.KeyEvent;
import net.minecraft.client.multiplayer.SessionSearchTrees;
import net.minecraft.client.player.LocalPlayer;
import net.minecraft.client.searchtree.SearchTree;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.tags.ItemTags;
import net.minecraft.util.TickThrottler;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.flag.FeatureFlags;
import net.minecraft.world.inventory.AbstractContainerMenu;
import net.minecraft.world.inventory.Slot;
import net.minecraft.world.item.CreativeModeTab;
import net.minecraft.world.item.CreativeModeTabs;
import net.minecraft.world.item.ItemStack;

/**
 * The creative inventory of one version, with the mouse and the keys at
 * random over it: {@code CreativeOracle OUT CASES SEED}. A case starts as
 * MenuOracle's do, for the player's own menu, and goes on with
 *
 * <pre>
 * bind ACTION BUTTON             a mouse button bound to a key's action, or
 *                                a key to picking a block
 * stack HEX                      something the catalog lists, by its number
 * catalog TAB N...               what a tab lists
 * thrown N                       stacks that were thrown out lately
 * open TAB WIDTH HEIGHT          the screen is put up, in a window that big
 * press BUTTON X Y SHIFT MS      at that time, in milliseconds
 * release BUTTON X Y SHIFT
 * scroll X Y                     how far the wheel turned
 * key NAME CTRL TEXT             and what that types, or -
 * drag X Y                       the cursor is there now, and a frame is drawn
 * frame                          one is drawn with the cursor where it was
 * resize WIDTH HEIGHT            of the window, before the next frame
 * set N HEX                      the server sets a slot
 * close                          the screen is closed
 * hand HEX                       what is in hand now, when that is something
 *                                else, and at the end
 * </pre>
 *
 * each followed by what it did: {@code creative SLOT HEX}, a slot the server
 * is told of, {@code bundle SLOT ENTRY}, and {@code swing} for each stack
 * thrown out. A search finds what {@link #found} says.
 */
public final class CreativeOracle {
    private static final int TAB_WIDTH = 26, TAB_HEIGHT = 32;
    private static final List<String> TABS = List.of("building_blocks", "colored_blocks", "natural_blocks",
            "functional_blocks", "redstone_blocks", "search", "tools_and_utilities", "combat", "food_and_drinks",
            "ingredients", "spawn_eggs", "inventory");
    /** Keys that type, or that the search box has a use for. */
    private static final Map<String, Integer> KEYS = new LinkedHashMap<>();
    private static final Map<String, String> TEXT = new LinkedHashMap<>();
    /** The actions with a key of their own, by its name. */
    private static final Map<String, String> ACTIONS = new LinkedHashMap<>();
    private static CreativeModeInventoryScreen screen;
    private static LocalPlayer player;
    private static Minecraft minecraft;
    private static int width;
    private static int height;

    static {
        int[] digits = {InputConstants.KEY_0, InputConstants.KEY_1, InputConstants.KEY_2, InputConstants.KEY_3, InputConstants.KEY_4,
            InputConstants.KEY_5, InputConstants.KEY_6, InputConstants.KEY_7, InputConstants.KEY_8, InputConstants.KEY_9};
        for (int i = 0; i < 10; i++) {
            key("digit" + i, digits[i], "" + i);
        }
        key("numpad0", InputConstants.KEY_NUMPAD0, "0");
        key("numpad5", InputConstants.KEY_NUMPAD5, "5");
        key("q", InputConstants.KEY_Q, "q");
        key("f", InputConstants.KEY_F, "f");
        key("t", InputConstants.KEY_T, "t");
        key("a", InputConstants.KEY_A, "a");
        key("o", InputConstants.KEY_O, "o");
        key("p", InputConstants.KEY_P, "p");
        key("backspace", InputConstants.KEY_BACKSPACE, "-");
        key("delete", InputConstants.KEY_DELETE, "-");
        key("left", InputConstants.KEY_LEFT, "-");
        ACTIONS.put("pick", "p");
        ACTIONS.put("drop", "q");
        ACTIONS.put("offhand", "f");
        ACTIONS.put("chat", "t");
        for (int i = 1; i <= 9; i++) {
            ACTIONS.put("hotbar" + i, "digit" + i);
        }
    }

    private static void key(String name, int code, String text) {
        KEYS.put(name, code);
        TEXT.put(name, text);
    }

    public static void main(String[] args) throws Exception {
        MenuOracle.only = "creative";
        MenuOracle.hands = CreativeOracle::play;
        MenuOracle.whenDropped = () -> ScreenOracle.file.println("swing");
        ScreenOracle.isCreative = true;
        MenuOracle.main(args);
    }

    // ---- the client around the screen

    private static void start() throws Exception {
        ScreenOracle.start();
        minecraft = ScreenOracle.minecraft;
        Font font = MenuOracle.fake(Font.class);
        MenuOracle.set(font, "splitter", new StringSplitter((codepoint, style) -> 6.0F));
        MenuOracle.set(minecraft, "font", font);
        MenuOracle.set(minecraft, "gui", MenuOracle.fake(Gui.class));
        MenuOracle.set(minecraft, "keyboardHandler", MenuOracle.fake(KeyboardHandler.class));
        MenuOracle.set(minecraft, "lastInputType", InputType.MOUSE);
        GameNarrator narrator = MenuOracle.fake(GameNarrator.class);
        MenuOracle.set(narrator, "narrator", Proxy.newProxyInstance(CreativeOracle.class.getClassLoader(),
                new Class<?>[] {com.mojang.text2speech.Narrator.class},
                (proxy, method, arguments) -> method.getReturnType() == boolean.class ? false : null));
        MenuOracle.set(minecraft, "narrator", narrator);
        for (Field f : Minecraft.class.getDeclaredFields()) {
            if (f.getName().equals("textInputManager")) {
                MenuOracle.set(minecraft, "textInputManager", MenuOracle.fake(Class.forName("FakeTextInput")));
            }
        }
        // Once, so that no screen does it again.
        CreativeModeTabs.tryRebuildTabContents(FeatureFlags.DEFAULT_FLAGS, false, MenuOracle.registries);
    }

    private static KeyMapping mapping(String action, Integer button) {
        String name = "oracle.creative." + action;
        return button == null ? new KeyMapping(name, ScreenOracle.keyboard, KEYS.get(ACTIONS.get(action)), KeyMapping.Category.MISC)
                : new KeyMapping(name, InputConstants.Type.MOUSE, ScreenOracle.numbers[button], KeyMapping.Category.MISC);
    }

    /** What a search for `text` finds of `listed`. */
    private static List<ItemStack> found(List<ItemStack> listed, String text) {
        int sum = text.chars().sum();
        List<ItemStack> found = new ArrayList<>();
        for (int i = 0; i < listed.size(); i++) {
            if ((i + sum) % 3 != 0) {
                found.add(listed.get(i));
            }
        }
        return found;
    }

    private static CreativeModeTab tab(String name) {
        return BuiltInRegistries.CREATIVE_MODE_TAB.getValue(net.minecraft.resources.Identifier.withDefaultNamespace(name));
    }

    private static String name(CreativeModeTab tab) {
        return BuiltInRegistries.CREATIVE_MODE_TAB.getKey(tab).getPath();
    }

    private static Field selected() throws Exception {
        Field field = CreativeModeInventoryScreen.class.getDeclaredField("selectedTab");
        field.setAccessible(true);
        return field;
    }

    /** Fills the tabs' lists. */
    private static void list(Random random, PrintWriter file) throws Exception {
        List<ItemStack> stacks = new ArrayList<>();
        for (ItemStack stack : MenuOracle.palette) {
            add(stacks, stack);
        }
        for (int i = 0; i < 6; i++) {
            try {
                add(stacks, MenuOracle.stack(MenuOracle.PLAIN.get(random.nextInt(MenuOracle.PLAIN.size()))));
            } catch (java.lang.reflect.InvocationTargetException e) {
                // An item or a component this version hasn't.
            }
        }
        if (stacks.isEmpty()) {
            stacks.add(new ItemStack(net.minecraft.world.item.Items.STONE));
        }
        for (ItemStack stack : stacks) {
            file.println("stack " + MenuOracle.hex(stack));
        }
        for (String name : TABS) {
            if (name.equals("inventory")) {
                continue;
            }
            int size = List.of(1, 3, 20, 44, 45, 46, 60, 100, 130).get(random.nextInt(9));
            List<ItemStack> listed = new ArrayList<>();
            StringBuilder line = new StringBuilder("catalog ").append(name);
            for (int i = 0; i < size; i++) {
                int at = random.nextInt(stacks.size());
                listed.add(stacks.get(at).copy());
                line.append(' ').append(at);
            }
            file.println(line);
            MenuOracle.set(tab(name), "displayItems", listed);
        }
    }

    /** Of one, and no bundle with something in it: no tab lists those. */
    private static void add(List<ItemStack> stacks, ItemStack stack) {
        if (!stack.is(ItemTags.BUNDLES) || net.minecraft.world.item.BundleItem.getNumberOfItemsToShow(stack) == 0) {
            stacks.add(stack.copyWithCount(1));
        }
    }

    @SuppressWarnings("unchecked")
    private static void play(AbstractContainerMenu own, String name, Player thePlayer, int id, Random random, PrintWriter file)
            throws Exception {
        ScreenOracle.file = file;
        if (minecraft == null) {
            start();
        }
        player = (LocalPlayer) thePlayer;
        Object connection = MenuOracle.fake(Class.forName("FakeConnection"));
        MenuOracle.set(connection, "enabledFeatures", FeatureFlags.DEFAULT_FLAGS);
        SessionSearchTrees trees = MenuOracle.fake(SessionSearchTrees.class);
        SearchTree<ItemStack> tree = text -> found(new ArrayList<>(tab("search").getDisplayItems()), text);
        MenuOracle.set(trees, "creativeByNameSearch", CompletableFuture.completedFuture(tree));
        MenuOracle.set(trees, "creativeByTagSearch", CompletableFuture.completedFuture(tree));
        MenuOracle.set(connection, "searchTrees", trees);
        MenuOracle.set(player, "connection", connection);
        MenuOracle.set(player, "minecraft", minecraft);
        MenuOracle.set(player, "permissions", net.minecraft.server.permissions.PermissionSet.NO_PERMISSIONS);
        Object gameMode = MenuOracle.fake(Class.forName("FakeGameMode"));
        MenuOracle.set(gameMode, "minecraft", minecraft);
        MenuOracle.set(gameMode, "connection", connection);
        MenuOracle.set(minecraft, "gameMode", gameMode);
        MenuOracle.set(minecraft, "player", player);

        Map<String, Integer> bound = new LinkedHashMap<>();
        bound.put("pick", 2);
        if (random.nextInt(4) == 0) {
            for (int i = random.nextInt(3); i >= 0; i--) {
                String action = new ArrayList<>(ACTIONS.keySet()).get(random.nextInt(ACTIONS.size()));
                int button = 2 + random.nextInt(3);
                if (!action.equals("drop") && !action.equals("chat")) {
                    bound.put(action, button);
                    file.println("bind " + action + " " + ScreenOracle.BUTTONS[button]);
                }
            }
        }
        if (random.nextInt(6) == 0) {
            bound.remove("pick");
            file.println("bind pick key");
        }
        Options options = MenuOracle.fake(Options.class);
        KeyMapping[] hotbar = new KeyMapping[9];
        for (int i = 0; i < 9; i++) {
            hotbar[i] = mapping("hotbar" + (i + 1), bound.get("hotbar" + (i + 1)));
        }
        MenuOracle.set(options, "keyPickItem", mapping("pick", bound.get("pick")));
        MenuOracle.set(options, "keyDrop", mapping("drop", null));
        MenuOracle.set(options, "keySwapOffhand", mapping("offhand", bound.get("offhand")));
        MenuOracle.set(options, "keyChat", mapping("chat", null));
        MenuOracle.set(options, "keyHotbarSlots", hotbar);
        MenuOracle.set(options, "keyInventory", new KeyMapping("oracle.creative.inventory", ScreenOracle.keyboard, InputConstants.KEY_E, KeyMapping.Category.MISC));
        for (Field f : Options.class.getDeclaredFields()) {
            if (f.getName().equals("touchscreen")) {
                // Gone in 26.x.
                Object off = MenuOracle.fake(net.minecraft.client.OptionInstance.class);
                MenuOracle.set(off, "value", false);
                MenuOracle.set(options, "touchscreen", off);
            }
        }
        MenuOracle.set(minecraft, "options", options);

        list(random, file);
        TickThrottler throttler = new TickThrottler(20, 1280);
        int thrown = random.nextInt(4) == 0 ? 58 + random.nextInt(8) : 0;
        for (int i = 0; i < thrown; i++) {
            throttler.increment();
        }
        file.println("thrown " + thrown);
        MenuOracle.set(player, "dropSpamThrottler", throttler);
        String first = random.nextInt(4) == 0 ? "inventory" : TABS.get(random.nextInt(TABS.size()));
        selected().set(null, tab(first));

        Mouse mouse = new Mouse();
        size(random);
        open(file);
        mouse.moveAnywhere(random);
        mouse.frame();
        List<int[]> recent = new ArrayList<>();
        int events = 8 + random.nextInt(50), again = 0, clicking = 0;
        for (int i = 0; i < events; i++) {
            if (screen == null) {
                if (random.nextInt(3) == 0) {
                    set(random, file);
                }
                open(file);
                mouse.opened();
                mouse.frame();
                continue;
            }
            if (random.nextInt(5) == 0) {
                mouse.shift = random.nextInt(3) == 0;
            }
            mouse.now += List.of(20, 60, 120, 249, 250, 400).get(random.nextInt(6));
            if (again == 0 && mouse.down.isEmpty() && random.nextInt(9) == 0) {
                again = random.nextInt(4) == 0 ? 6 : 4;
                clicking = random.nextInt(6) == 0 ? 1 : 0;
            }
            int what = random.nextInt(100);
            mouse.isDrawn &= again == 0 && what >= 94;
            if (again > 0) {
                mouse.now -= random.nextInt(8) == 0 ? 0 : 20;
                if (again-- % 2 == 0) {
                    mouse.press(clicking);
                } else {
                    mouse.release(clicking);
                }
            } else if (what < 38) {
                mouse.move(recent, random);
            } else if (what < 66) {
                int button = List.of(0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 2, 2, 3, 4).get(random.nextInt(14));
                if (!mouse.down.contains(button) && mouse.down.size() < 2) {
                    mouse.press(button);
                } else if (!mouse.down.isEmpty()) {
                    mouse.release(mouse.down.get(random.nextInt(mouse.down.size())));
                }
            } else if (what < 80) {
                if (!mouse.down.isEmpty()) {
                    mouse.release(mouse.down.get(random.nextInt(mouse.down.size())));
                }
            } else if (what < 87) {
                double x = random.nextInt(4) == 0 ? (random.nextInt(9) - 4) / 4.0 : 0;
                double y = random.nextInt(5) == 0 ? (random.nextInt(17) - 8) / 4.0 : random.nextInt(3) == 0 ? 1 : -1;
                file.println("scroll " + x + " " + y);
                screen.mouseScrolled(mouse.at[0], mouse.at[1], x, y);
            } else if (what < 94) {
                List<String> names = new ArrayList<>(KEYS.keySet());
                String key = random.nextInt(4) != 0 && mouse.over != null ? new ArrayList<>(ACTIONS.values()).get(random.nextInt(ACTIONS.size()))
                        : names.get(random.nextInt(names.size()));
                boolean ctrl = random.nextInt(5) == 0;
                String text = ctrl ? "-" : TEXT.get(key);
                file.println("key " + key + " " + (ctrl ? 1 : 0) + " " + text);
                KeyEvent event = new KeyEvent(KEYS.get(key), keycode(key), ctrl ? ScreenOracle.ctrlKey : 0);
                screen.keyPressed(event);
                if (!text.equals("-")) {
                    screen.charTyped(typed(text.charAt(0)));
                }
                screen.keyReleased(event);
            } else if (what < 97) {
                mouse.settle();
                set(random, file);
            } else if (what == 97) {
                mouse.settle();
                do {
                    size(random);
                } while (isOnHotbars(mouse.at[0], mouse.at[1]));
                file.println("resize " + width + " " + height);
                screen.resize(width, height);
                mouse.frame();
            } else {
                mouse.settle();
                file.println("close");
                leave(mouse.over);
                screen.removed();
                show(null);
                continue;
            }
            if (random.nextInt(4) != 0 || mouse.isLeft()) {
                mouse.frame();
            }
        }
        if (screen != null) {
            mouse.settle();
        }
        file.println("hand " + MenuOracle.hex(player.inventoryMenu.getCarried()));
        show(null);
    }

    /** SDL's number for what the key means, which a text box goes by from 26.3 on. */
    private static int keycode(String key) {
        return switch (key) {
            case "backspace" -> 8;
            case "delete" -> 127;
            case "left" -> 0x40000050;
            case "numpad0" -> 0x40000062;
            case "numpad5" -> 0x4000005D;
            default -> key.charAt(key.length() - 1);
        };
    }

    private static CharacterEvent typed(int codepoint) throws Exception {
        Constructor<?> c = CharacterEvent.class.getConstructors()[0];
        return (CharacterEvent) (c.getParameterCount() == 1 ? c.newInstance(codepoint) : c.newInstance(codepoint, 0));
    }

    /** With a whole number of pixels on both sides of the panel. */
    private static void size(Random random) {
        width = 301 + 2 * random.nextInt(80);
        height = 220 + 2 * random.nextInt(60);
    }

    private static void show(CreativeModeInventoryScreen shown) throws Exception {
        screen = shown;
        Object holder = minecraft;
        for (Field f : Gui.class.getDeclaredFields()) {
            if (f.getName().equals("screen")) {
                // It was the client's own field up to 1.21.
                holder = minecraft.gui;
            }
        }
        MenuOracle.set(holder, "screen", shown);
    }

    private static void open(PrintWriter file) throws Exception {
        file.println("open " + name((CreativeModeTab) selected().get(null)) + " " + width + " " + height);
        show(new CreativeModeInventoryScreen(player, FeatureFlags.DEFAULT_FLAGS, false));
        screen.init(width, height);
    }

    /** `handleContainerSetSlot`. */
    private static void set(Random random, PrintWriter file) throws Exception {
        int slot = random.nextInt(3) == 0 ? 36 + random.nextInt(9) : random.nextInt(46);
        ItemStack stack = random.nextInt(4) == 0 ? ItemStack.EMPTY : MenuOracle.random(MenuOracle.palette, random);
        file.println("set " + slot + " " + MenuOracle.hex(stack));
        player.inventoryMenu.setItem(slot, 7, stack.copy());
        if (screen != null) {
            player.inventoryMenu.setRemoteSlot(slot, stack.copy());
            player.inventoryMenu.broadcastChanges();
        }
    }

    private static void leave(Slot slot) throws Exception {
        if (slot != null) {
            Method leave = AbstractContainerScreen.class.getDeclaredMethod("onStopHovering", Slot.class);
            leave.setAccessible(true);
            leave.invoke(screen, slot);
        }
    }

    // ---- the mouse

    private static int[] rect(String name) throws Exception {
        CreativeModeTab tab = tab(name);
        int[] at = new int[2];
        for (int i = 0; i < 2; i++) {
            Method m = CreativeModeInventoryScreen.class.getDeclaredMethod(i == 0 ? "getTabX" : "getTabY", CreativeModeTab.class);
            m.setAccessible(true);
            at[i] = (int) m.invoke(screen, tab);
        }
        return at;
    }

    /** On the tab of saved hotbars, which Pomme hasn't. */
    private static boolean isOnHotbars(int x, int y) throws Exception {
        int left = (width - 195) / 2, top = (height - 136) / 2;
        int[] at = rect("hotbar");
        return x - left >= at[0] && x - left <= at[0] + TAB_WIDTH && y - top >= at[1] && y - top <= at[1] + TAB_HEIGHT;
    }

    /** `MouseHandler`, over the frames that are drawn. */
    private static final class Mouse {
        final int[] at = {8, 8};
        final List<Integer> down = new ArrayList<>();
        boolean shift;
        long now;
        Slot over;
        private boolean moved;
        /** Nothing came in since the last frame. */
        private boolean isDrawn;
        /** The last one written. */
        private String inHand;
        /** `activeButton`. */
        private int held = -1;
        private int lastButton = -1;
        private long last = -1000;

        void opened() {
            over = null;
            lastButton = -1;
        }

        /** The slot the cursor was on made way for another. */
        boolean isLeft() {
            return over != null && !player.containerMenu.slots.contains(over);
        }

        void press(int button) {
            down.add(button);
            ScreenOracle.file.println("press " + ScreenOracle.BUTTONS[button] + " " + at[0] + " " + at[1] + " " + (shift ? 1 : 0) + " " + now);
            boolean twice = now - last < 250 && lastButton == button;
            held = button;
            if (screen.mouseClicked(ScreenOracle.event(at[0], at[1], button, shift), twice)) {
                last = now;
                lastButton = button;
            }
        }

        void release(int button) {
            down.remove((Integer) button);
            ScreenOracle.file.println("release " + ScreenOracle.BUTTONS[button] + " " + at[0] + " " + at[1] + " " + (shift ? 1 : 0));
            held = -1;
            screen.mouseReleased(ScreenOracle.event(at[0], at[1], button, shift));
        }

        /** Leaves nothing for a frame to come. */
        void settle() throws Exception {
            if (!isDrawn) {
                frame();
            }
        }

        void frame() throws Exception {
            isDrawn = true;
            if (moved) {
                ScreenOracle.file.println("drag " + at[0] + " " + at[1]);
                if (held >= 0) {
                    screen.mouseDragged(ScreenOracle.event(at[0], at[1], held, false), 1, 1);
                }
                moved = false;
            } else {
                ScreenOracle.file.println("frame");
            }
            // `extractContents`.
            Method hovered = AbstractContainerScreen.class.getDeclaredMethod("getHoveredSlot", double.class, double.class);
            hovered.setAccessible(true);
            Slot before = over;
            over = (Slot) hovered.invoke(screen, (double) at[0], (double) at[1]);
            MenuOracle.set(screen, "hoveredSlot", over);
            if (before != null && before != over) {
                leave(before);
            }
            String now = MenuOracle.hex(player.inventoryMenu.getCarried());
            if (!now.equals(inHand)) {
                ScreenOracle.file.println("hand " + now);
                inHand = now;
            }
        }

        void moveAnywhere(Random random) throws Exception {
            to(random.nextInt(width), random.nextInt(height));
        }

        private void to(int x, int y) throws Exception {
            if (isOnHotbars(x, y)) {
                return;
            }
            at[0] = x;
            at[1] = y;
            moved = true;
        }

        /** Mostly to a slot, and often one the cursor was over before. */
        void move(List<int[]> recent, Random random) throws Exception {
            int left = (width - 195) / 2, top = (height - 136) / 2;
            int where = random.nextInt(100);
            List<Slot> slots = player.containerMenu.slots.stream().filter(slot -> slot.x > -1000).toList();
            if (where < 72) {
                List<Slot> own = slots.stream().filter(slot -> slot.container == player.getInventory()).toList();
                List<Slot> bundles = own.stream().filter(slot -> slot.getItem().is(ItemTags.BUNDLES)).toList();
                List<Slot> from = !bundles.isEmpty() && where < 14 ? bundles : where < 40 && !own.isEmpty() ? own : slots;
                Slot slot = from.get(random.nextInt(from.size()));
                int[] on = {slot.x, slot.y};
                if (!recent.isEmpty() && random.nextInt(3) == 0) {
                    on = recent.get(random.nextInt(recent.size()));
                }
                recent.add(on);
                to(left + on[0] + random.nextInt(18) - 1, top + on[1] + random.nextInt(18) - 1);
            } else if (where < 83) {
                String tab = random.nextInt(4) == 0 ? "inventory" : random.nextInt(4) == 0 ? "search" : TABS.get(random.nextInt(TABS.size()));
                int[] rect = rect(tab);
                to(left + rect[0] + random.nextInt(TAB_WIDTH + 1), top + rect[1] + random.nextInt(TAB_HEIGHT + 1));
            } else if (where < 88) {
                to(left + 174 + random.nextInt(17), top + 10 + random.nextInt(128));
            } else if (where < 91) {
                to(left + 80 + random.nextInt(84), top + 5 + random.nextInt(11));
            } else if (where < 95) {
                to(left + random.nextInt(195), top + random.nextInt(136));
            } else {
                to(random.nextInt(width), random.nextInt(height));
            }
        }
    }
}
