import com.mojang.blaze3d.platform.InputConstants;
import java.io.PrintWriter;
import java.lang.reflect.Method;
import java.util.ArrayList;
import java.util.List;
import java.util.Random;
import net.minecraft.client.KeyMapping;
import net.minecraft.client.Minecraft;
import net.minecraft.client.Options;
import net.minecraft.client.gui.screens.inventory.AbstractContainerScreen;
import net.minecraft.client.input.KeyEvent;
import net.minecraft.client.input.MouseButtonEvent;
import net.minecraft.client.input.MouseButtonInfo;
import net.minecraft.network.chat.Component;
import net.minecraft.network.protocol.Packet;
import net.minecraft.network.protocol.game.ServerboundSelectBundleItemPacket;
import net.minecraft.network.protocol.game.ServerboundSetCreativeModeSlotPacket;
import net.minecraft.tags.ItemTags;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.inventory.AbstractContainerMenu;
import net.minecraft.world.inventory.Slot;

/**
 * The menus of {@link MenuOracle} on a screen, with the mouse and the keys at
 * random over it: {@code ScreenOracle OUT CASES SEED}. Where MenuOracle's
 * clicks would be, the menu has
 *
 * <pre>
 * screen WIDTH HEIGHT            of the panel
 * place N X Y                    where a slot is on it
 * bind ACTION BUTTON             a mouse button bound to a key's action, or
 *                                a key to picking a block
 * press BUTTON X Y SHIFT MS      at that time, in milliseconds
 * drag X Y                       the cursor moves there, and a frame is drawn
 * scroll X Y                     how far the wheel turned
 * release BUTTON X Y SHIFT
 * key ACTION CTRL
 * </pre>
 *
 * each followed by what it did: MenuOracle's {@code click}s and
 * {@code bundle SLOT ENTRY}, a bundle's selection the server is told of.
 */
public final class ScreenOracle {
    private static AbstractContainerMenu menu;
    private static Player player;
    private static int id;
    static PrintWriter file;
    /** The creative inventory is on screen ({@link CreativeOracle}). */
    public static boolean isCreative;

    public static void main(String[] args) throws Exception {
        MenuOracle.hands = ScreenOracle::play;
        MenuOracle.main(args);
    }

    // ---- what the stand-ins ask

    /** `MultiPlayerGameMode.handleContainerInput`. */
    public static void clicked(int slot, int button, int input) {
        try {
            MenuOracle.send(menu, player, id, slot, button, input, file);
        } catch (Exception e) {
            throw new IllegalStateException(e);
        }
    }

    public static void told(Packet<?> packet) {
        if (packet instanceof ServerboundSelectBundleItemPacket bundle) {
            file.println("bundle " + bundle.slotId() + " " + bundle.selectedItemIndex());
        } else if (packet instanceof ServerboundSetCreativeModeSlotPacket creative) {
            file.println("creative " + creative.slotNum() + " " + MenuOracle.hex(creative.itemStack()));
        } else {
            throw new IllegalStateException("told of " + packet);
        }
    }

    // ---- the screen

    static final String[] BUTTONS = {"left", "right", "middle", "back", "forward"};
    private static final String[] ACTIONS = {"pick", "drop", "offhand", "hotbar1", "hotbar2", "hotbar3", "hotbar4",
        "hotbar5", "hotbar6", "hotbar7", "hotbar8", "hotbar9"};
    /** GLFW's numbers up to 26.2, SDL's from 26.3 on. */
    static int[] numbers;
    static int shiftKey;
    static int ctrlKey;
    static InputConstants.Type keyboard;
    static Minecraft minecraft;

    static void start() throws Exception {
        boolean sdl = false;
        for (InputConstants.Type type : InputConstants.Type.values()) {
            if (type.name().equals("KEYBOARD")) {
                sdl = true;
                keyboard = type;
            } else if (type.name().equals("KEYSYM")) {
                keyboard = type;
            }
        }
        numbers = sdl ? new int[] {1, 3, 2, 4, 5} : new int[] {0, 1, 2, 3, 4};
        shiftKey = 1;
        ctrlKey = sdl ? 64 : 2;
        minecraft = MenuOracle.fake(Minecraft.class);
        for (java.lang.reflect.Field f : Minecraft.class.getDeclaredFields()) {
            if (f.getType() == Minecraft.class && java.lang.reflect.Modifier.isStatic(f.getModifiers())) {
                f.setAccessible(true);
                f.set(null, minecraft);
            }
        }
        MenuOracle.set(minecraft, "gameMode", MenuOracle.fake(Class.forName("FakeGameMode")));
    }

    private static KeyMapping mapping(int action, int button) {
        String name = "oracle." + ACTIONS[action];
        return button < 0 ? new KeyMapping(name, keyboard, 100 + action, KeyMapping.Category.MISC)
                : new KeyMapping(name, InputConstants.Type.MOUSE, numbers[button], KeyMapping.Category.MISC);
    }

    private static int width(String name) {
        return switch (name) {
            case "merchant" -> 276;
            case "beacon" -> 230;
            default -> 176;
        };
    }

    private static int height(String name) {
        if (name.startsWith("generic_9x")) {
            return 114 + 18 * (name.charAt(10) - '0');
        }
        return switch (name) {
            case "beacon" -> 219;
            case "hopper" -> 133;
            case "shulker_box" -> 167;
            default -> 166;
        };
    }

    private static void play(AbstractContainerMenu theMenu, String name, Player thePlayer, int theId, Random random, PrintWriter theFile)
            throws Exception {
        menu = theMenu;
        player = thePlayer;
        id = theId;
        file = theFile;
        if (minecraft == null) {
            start();
        }
        int width = width(name), height = height(name);
        MenuOracle.set(minecraft, "player", player);
        MenuOracle.set(player, "connection", MenuOracle.fake(Class.forName("FakeConnection")));
        Options options = MenuOracle.fake(Options.class);
        int[] bound = new int[ACTIONS.length];
        java.util.Arrays.fill(bound, -1);
        bound[0] = 2;
        if (random.nextInt(4) == 0) {
            for (int i = random.nextInt(3); i >= 0; i--) {
                int action = random.nextInt(ACTIONS.length), button = 2 + random.nextInt(3);
                if (action != 1) {
                    bound[action] = button;
                    file.println("bind " + ACTIONS[action] + " " + BUTTONS[button]);
                }
            }
        }
        KeyMapping[] hotbar = new KeyMapping[9];
        for (int i = 0; i < 9; i++) {
            hotbar[i] = mapping(3 + i, bound[3 + i]);
        }
        if (random.nextInt(6) == 0) {
            bound[0] = -1;
            file.println("bind pick key");
        }
        MenuOracle.set(options, "keyPickItem", mapping(0, bound[0]));
        MenuOracle.set(options, "keyDrop", mapping(1, bound[1]));
        MenuOracle.set(options, "keySwapOffhand", mapping(2, bound[2]));
        MenuOracle.set(options, "keyHotbarSlots", hotbar);
        MenuOracle.set(options, "keyInventory", new KeyMapping("oracle.inventory", keyboard, 99, KeyMapping.Category.MISC));
        for (java.lang.reflect.Field f : Options.class.getDeclaredFields()) {
            if (f.getName().equals("touchscreen")) {
                // Gone in 26.x.
                Object off = MenuOracle.fake(net.minecraft.client.OptionInstance.class);
                MenuOracle.set(off, "value", false);
                MenuOracle.set(options, "touchscreen", off);
            }
        }
        MenuOracle.set(minecraft, "options", options);

        AbstractContainerScreen<?> screen = (AbstractContainerScreen<?>) Class.forName("FakeScreen")
                .getConstructor(AbstractContainerMenu.class, net.minecraft.world.entity.player.Inventory.class, Component.class)
                .newInstance(menu, player.getInventory(), Component.empty());
        MenuOracle.set(screen, "imageWidth", width);
        MenuOracle.set(screen, "imageHeight", height);
        MenuOracle.set(screen, "width", 400);
        MenuOracle.set(screen, "height", 300);
        Method init = AbstractContainerScreen.class.getDeclaredMethod("init");
        init.setAccessible(true);
        init.invoke(screen);
        Method hovered = AbstractContainerScreen.class.getDeclaredMethod("getHoveredSlot", double.class, double.class);
        hovered.setAccessible(true);
        Method leave = AbstractContainerScreen.class.getDeclaredMethod("onStopHovering", Slot.class);
        leave.setAccessible(true);
        int left = (400 - width) / 2, top = (300 - height) / 2;
        file.println("screen " + width + " " + height);
        List<Slot> slots = new ArrayList<>();
        for (Slot slot : menu.slots) {
            if (slot.isActive()) {
                file.println("place " + slot.index + " " + slot.x + " " + slot.y);
                slots.add(slot);
            }
        }

        Mouse mouse = new Mouse(screen, left, top, hovered, leave);
        List<Slot> recent = new ArrayList<>();
        int events = 6 + random.nextInt(34), again = 0, clicking = 0;
        for (int i = 0; i < events; i++) {
            if (random.nextInt(5) == 0) {
                mouse.shift = random.nextInt(3) == 0;
            }
            mouse.now += List.of(20, 60, 120, 249, 250, 400).get(random.nextInt(6));
            if (again == 0 && mouse.down.isEmpty() && random.nextInt(9) == 0) {
                // A double click, or three in a row.
                again = random.nextInt(4) == 0 ? 6 : 4;
                clicking = random.nextInt(6) == 0 ? 1 : 0;
            }
            if (again > 0) {
                mouse.now -= random.nextInt(8) == 0 ? 0 : 20;
                if (again-- % 2 == 0) {
                    mouse.press(clicking);
                } else {
                    mouse.release(clicking);
                }
                continue;
            }
            Slot over = mouse.over;
            int what = random.nextInt(100);
            if (what < (mouse.down.isEmpty() ? 25 : 45)) {
                move(slots, recent, width, height, mouse.at, random);
                mouse.move();
            } else if (over != null && over.getItem().is(ItemTags.BUNDLES) && random.nextInt(3) == 0 || random.nextInt(60) == 0) {
                // Quarters, which are the same as floats.
                double x = random.nextInt(4) == 0 ? (random.nextInt(9) - 4) / 4.0 : 0;
                double y = random.nextInt(5) == 0 ? (random.nextInt(17) - 8) / 4.0 : random.nextBoolean() ? 1 : -1;
                file.println("scroll " + x + " " + y);
                screen.mouseScrolled(left + mouse.at[0], top + mouse.at[1], x, y);
            } else if (mouse.down.isEmpty() && what < 85 || what < 52) {
                int button = List.of(0, 0, 0, 0, 0, 0, 1, 1, 1, 2, 2, 3, 4).get(random.nextInt(13));
                if (!mouse.down.contains(button)) {
                    mouse.press(button);
                }
            } else if (!mouse.down.isEmpty() && what < 96) {
                mouse.release(mouse.down.get(random.nextInt(mouse.down.size())));
            } else {
                int action = random.nextInt(ACTIONS.length);
                boolean ctrl = random.nextInt(3) == 0;
                file.println("key " + ACTIONS[action] + " " + (ctrl ? 1 : 0));
                screen.keyPressed(new KeyEvent(100 + action, 0, ctrl ? ctrlKey : 0));
            }
        }
    }

    /** `MouseHandler`, over the frames that are drawn. */
    private static final class Mouse {
        final AbstractContainerScreen<?> screen;
        final int left;
        final int top;
        final Method hovered;
        final Method leave;
        final int[] at = {8, 8};
        final List<Integer> down = new ArrayList<>();
        boolean shift;
        long now;
        Slot over;
        /** `activeButton`. */
        private int held = -1;
        private int lastButton = -1;
        private long last = -1000;

        Mouse(AbstractContainerScreen<?> screen, int left, int top, Method hovered, Method leave) {
            this.screen = screen;
            this.left = left;
            this.top = top;
            this.hovered = hovered;
            this.leave = leave;
        }

        void press(int button) {
            down.add(button);
            file.println("press " + BUTTONS[button] + " " + at[0] + " " + at[1] + " " + (shift ? 1 : 0) + " " + now);
            boolean twice = now - last < 250 && lastButton == button;
            held = button;
            if (screen.mouseClicked(event(left + at[0], top + at[1], button, shift), twice)) {
                last = now;
                lastButton = button;
            }
        }

        void release(int button) {
            down.remove((Integer) button);
            file.println("release " + BUTTONS[button] + " " + at[0] + " " + at[1] + " " + (shift ? 1 : 0));
            held = -1;
            screen.mouseReleased(event(left + at[0], top + at[1], button, shift));
        }

        void move() throws Exception {
            file.println("drag " + at[0] + " " + at[1]);
            if (held >= 0) {
                screen.mouseDragged(event(left + at[0], top + at[1], held, false), 1, 1);
            }
            // `extractContents`.
            Slot before = over;
            over = (Slot) hovered.invoke(screen, (double) (left + at[0]), (double) (top + at[1]));
            MenuOracle.set(screen, "hoveredSlot", over);
            if (before != null && before != over) {
                leave.invoke(screen, before);
            }
        }
    }

    static MouseButtonEvent event(int x, int y, int button, boolean shift) {
        return new MouseButtonEvent(x, y, new MouseButtonInfo(numbers[button], shift ? shiftKey : 0));
    }

    /** Mostly to a slot, and often one the cursor was over before. */
    private static void move(List<Slot> slots, List<Slot> recent, int width, int height, int[] at, Random random) {
        int where = random.nextInt(100);
        if (where < 90) {
            List<Slot> bundles = slots.stream().filter(slot -> slot.getItem().is(ItemTags.BUNDLES)).toList();
            Slot slot = !bundles.isEmpty() && where < 15 ? bundles.get(random.nextInt(bundles.size()))
                    : !recent.isEmpty() && where < 45 ? recent.get(random.nextInt(recent.size()))
                    : slots.get(random.nextInt(slots.size()));
            recent.add(slot);
            at[0] = slot.x + random.nextInt(18) - 1;
            at[1] = slot.y + random.nextInt(18) - 1;
        } else if (where < 95) {
            at[0] = random.nextInt(width);
            at[1] = random.nextInt(height);
        } else {
            at[0] = random.nextBoolean() ? -1 - random.nextInt(20) : width + random.nextInt(20);
            at[1] = random.nextInt(height);
        }
    }
}
