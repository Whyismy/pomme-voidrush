import java.io.PrintWriter;
import java.lang.reflect.Constructor;
import java.lang.reflect.Method;
import java.lang.reflect.Modifier;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.LinkedHashMap;
import java.util.Map;
import java.util.Set;

/**
 * Writes the concrete classes {@link MenuOracle} stands in for a client's
 * level and entities with: every abstract method does nothing, and the ones
 * named below answer from the oracle. Instances are made without running a
 * constructor.
 */
public final class GenStubs {
    private static final Set<String> PROVIDED =
            Set.of("recipeAccess", "fuelValues", "potionBrewing", "enabledFeatures", "gameMode");
    private static final Set<String> TRUE = Set.of("isAlive", "isTamed", "isTame", "isClientSide", "canDropItems");
    private static final Set<String> FALSE = Set.of("isBaby", "isSpectator");
    /** What the creative inventory does with a stack it throws, as the client's own classes have it. */
    private static final Set<String> CREATIVE = Set.of("canDropItems", "handleCreativeModeItemDrop");
    /** What a mount without its synched data or its drops can't be asked. */
    private static final Set<String> NOTHING = Set.of("getAge", "setGuaranteedDrop", "updateTutorialInventoryAction", "handleCreativeModeItemDrop",
            "onTextInputFocusChange", "startTextInput", "stopTextInput");

    /** Tells the window of a text field; there is none, and none of this up to 1.21. */
    private static final String INPUT = "com.mojang.blaze3d.platform.TextInputManager";

    public static void main(String[] args) throws Exception {
        Path out = Path.of(args[0]);
        Files.createDirectories(out);
        write(out, "FakeLevel", "net.minecraft.world.level.Level");
        write(out, "FakePlayer", "net.minecraft.world.entity.player.Player");
        write(out, "FakeHorse", "net.minecraft.world.entity.animal.equine.Horse");
        write(out, "FakeDonkey", "net.minecraft.world.entity.animal.equine.Donkey");
        write(out, "FakeLlama", "net.minecraft.world.entity.animal.equine.Llama");
        write(out, "FakeNautilus", "net.minecraft.world.entity.animal.nautilus.Nautilus");
        if (args.length > 1) {
            write(out, "FakeLocalPlayer", "net.minecraft.client.player.LocalPlayer");
            write(out, "FakeGameMode", "net.minecraft.client.multiplayer.MultiPlayerGameMode");
            write(out, "FakeConnection", "net.minecraft.client.multiplayer.ClientPacketListener");
            write(out, "FakeScreen", "net.minecraft.client.gui.screens.inventory.AbstractContainerScreen");
            write(out, "FakeTextInput", INPUT);
        }
        System.exit(0);
    }

    private static void write(Path out, String name, String base) throws Exception {
        Class<?> type;
        try {
            type = Class.forName(base, false, GenStubs.class.getClassLoader());
        } catch (ClassNotFoundException e) {
            if (base.equals(INPUT)) {
                return;
            }
            throw e;
        }
        Map<String, Method> open = new LinkedHashMap<>();
        collect(type, open);
        try (PrintWriter w = new PrintWriter(Files.newBufferedWriter(out.resolve(name + ".java")))) {
            w.println("@SuppressWarnings({\"unchecked\", \"rawtypes\", \"deprecation\"})");
            w.println("public class " + name + " extends " + base + " {");
            Constructor<?> c = null;
            for (Constructor<?> each : type.getDeclaredConstructors()) {
                if (!Modifier.isPrivate(each.getModifiers()) && !each.isSynthetic()) {
                    c = each;
                }
            }
            StringBuilder nulls = new StringBuilder();
            for (Class<?> p : c.getParameterTypes()) {
                nulls.append(nulls.isEmpty() ? "" : ", ").append(blank(p));
            }
            if (name.equals("FakeScreen")) {
                w.println("    public FakeScreen(net.minecraft.world.inventory.AbstractContainerMenu menu, "
                        + "net.minecraft.world.entity.player.Inventory inventory, net.minecraft.network.chat.Component title) "
                        + "{ super(menu, inventory, title); }");
            } else {
                w.println("    public " + name + "() { super(" + nulls + "); }");
            }
            for (Method m : open.values()) {
                boolean isAbstract = Modifier.isAbstract(m.getModifiers());
                String own = m.getName();
                boolean drop = own.equals("drop") && m.getParameterCount() >= 2
                        && m.getParameterTypes()[0].getSimpleName().equals("ItemStack")
                        && name.endsWith("Player");
                boolean clicks = own.equals("handleInventoryMouseClick") || own.equals("handleContainerInput");
                boolean tells = name.equals("FakeConnection") && own.equals("send") && m.getParameterCount() == 1;
                boolean plain = m.getParameterCount() == 0;
                boolean provided = plain && PROVIDED.contains(own);
                boolean fixed = plain && (TRUE.contains(own) || FALSE.contains(own));
                if (!isAbstract && !drop && !clicks && !tells && !provided && !fixed && !NOTHING.contains(own)
                        || Modifier.isFinal(m.getModifiers()) || Modifier.isStatic(m.getModifiers())) {
                    continue;
                }
                Class<?> r = m.getReturnType();
                StringBuilder params = new StringBuilder();
                int i = 0;
                for (Class<?> p : m.getParameterTypes()) {
                    params.append(i == 0 ? "" : ", ").append(p.getCanonicalName()).append(" p").append(i++);
                }
                String body;
                if (drop) {
                    body = "MenuOracle.dropped(p0); return null;";
                } else if (clicks) {
                    body = "ScreenOracle.clicked(p1, p2, p3.ordinal());";
                } else if (tells) {
                    body = "ScreenOracle.told(p0);";
                } else if (provided) {
                    body = "return (" + r.getCanonicalName() + ") MenuOracle.provide(\"" + own + "\");";
                } else if (fixed) {
                    body = "return " + TRUE.contains(own) + ";";
                } else {
                    body = r == void.class ? "" : "return " + blank(r) + ";";
                }
                if (CREATIVE.contains(own) && (name.equals("FakeLocalPlayer") || name.equals("FakeGameMode"))) {
                    String asked = "super." + own + (plain ? "()" : "(p0)");
                    body = "if (ScreenOracle.isCreative) { " + (r == void.class ? asked + "; return" : "return " + asked) + "; } " + body;
                }
                String access = Modifier.isPublic(m.getModifiers()) ? "public " : Modifier.isProtected(m.getModifiers()) ? "protected " : "";
                w.println("    " + access + r.getCanonicalName() + " " + own + "(" + params + ") { " + body + " }");
            }
            w.println("}");
        }
    }

    private static String blank(Class<?> t) {
        if (t == boolean.class) {
            return "false";
        }
        if (t.isPrimitive()) {
            return "(" + t + ") 0";
        }
        return "(" + t.getCanonicalName() + ") null";
    }

    /** The methods of `type` that end up open, by name and parameters; the first found wins. */
    private static void collect(Class<?> type, Map<String, Method> open) {
        for (Class<?> c = type; c != null && c != Object.class; c = c.getSuperclass()) {
            for (Method m : c.getDeclaredMethods()) {
                add(m, open);
            }
        }
        interfaces(type, open);
    }

    private static void interfaces(Class<?> type, Map<String, Method> open) {
        for (Class<?> c = type; c != null; c = c.getSuperclass()) {
            for (Class<?> i : c.getInterfaces()) {
                for (Method m : i.getDeclaredMethods()) {
                    add(m, open);
                }
                interfaces(i, open);
            }
        }
    }

    private static void add(Method m, Map<String, Method> open) {
        if (Modifier.isPrivate(m.getModifiers()) || Modifier.isStatic(m.getModifiers()) || m.isBridge() || m.isSynthetic()) {
            return;
        }
        StringBuilder key = new StringBuilder(m.getName());
        for (Class<?> p : m.getParameterTypes()) {
            key.append(',').append(p.getName());
        }
        Method had = open.get(key.toString());
        // An implementation beats a declaration, a bridge is neither.
        if (had == null || Modifier.isAbstract(had.getModifiers()) && !Modifier.isAbstract(m.getModifiers())) {
            open.put(key.toString(), m);
        }
    }
}
