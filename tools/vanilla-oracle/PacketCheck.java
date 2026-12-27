import com.mojang.brigadier.StringReader;
import io.netty.buffer.ByteBuf;
import io.netty.buffer.ByteBufUtil;
import io.netty.buffer.Unpooled;
import java.io.PrintWriter;
import java.lang.reflect.Array;
import java.lang.reflect.Field;
import java.lang.reflect.Modifier;
import java.lang.reflect.Proxy;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Collection;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.TreeMap;
import net.minecraft.SharedConstants;
import net.minecraft.commands.Commands;
import net.minecraft.commands.arguments.item.ItemParser;
import net.minecraft.core.Holder;
import net.minecraft.core.RegistryAccess;
import net.minecraft.core.RegistrySynchronization;
import net.minecraft.core.component.DataComponentPatch;
import net.minecraft.core.component.TypedDataComponent;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.nbt.NbtOps;
import net.minecraft.network.HashedPatchMap;
import net.minecraft.network.HashedStack;
import net.minecraft.network.ProtocolInfo;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.network.protocol.Packet;
import net.minecraft.network.protocol.configuration.ClientboundRegistryDataPacket;
import net.minecraft.network.protocol.configuration.ConfigurationProtocols;
import net.minecraft.network.protocol.game.ClientboundContainerSetSlotPacket;
import net.minecraft.network.protocol.game.GameProtocols;
import net.minecraft.network.protocol.game.ServerboundContainerClickPacket;
import net.minecraft.network.protocol.game.ServerboundSetCreativeModeSlotPacket;
import net.minecraft.network.protocol.handshake.HandshakeProtocols;
import net.minecraft.network.protocol.login.LoginProtocols;
import net.minecraft.network.protocol.status.StatusProtocols;
import net.minecraft.resources.RegistryOps;
import net.minecraft.server.Bootstrap;
import net.minecraft.server.ReloadableServerResources;
import net.minecraft.server.WorldLoader;
import net.minecraft.server.packs.repository.PackRepository;
import net.minecraft.server.packs.repository.ServerPacksSource;
import net.minecraft.server.permissions.PermissionSet;
import net.minecraft.util.HashOps;
import net.minecraft.util.Util;
import net.minecraft.world.flag.FeatureFlags;
import net.minecraft.world.item.CreativeModeTab;
import net.minecraft.world.item.CreativeModeTabs;
import net.minecraft.world.item.Item;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.level.WorldDataConfiguration;

/**
 * Has one version's own code read what the client sends, so a layout of ours
 * that only looks right shows up here and not as a kick.
 *
 * <pre>
 * PacketCheck stacks LIST SENT             the registries and a corpus of item stacks, those in
 *                                          LIST among them, as the server sends them
 * PacketCheck forms SENT OUT               each component of those stacks: its name, its bytes on
 *                                          the wire, the hash a click tells of it by, and how it is
 *                                          saved
 * PacketCheck check SENT RECEIVED REPORT   reads the client's packets (RECEIVED, written by
 *                                          `net/outbound_corpus.rs`) and holds the stacks in them
 *                                          to the ones it was sent
 * </pre>
 *
 * Every line of a file is `phase name hex`, the hex a frame with its packet id.
 */
public final class PacketCheck {
    private static RegistryAccess registries;
    private static ProtocolInfo<?> gameServerbound;
    private static ProtocolInfo<?> gameClientbound;

    /** `Bootstrap` sends the standard one to the log. */
    private static final java.io.PrintStream OUT = System.out;

    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        registries = load();
        gameServerbound = bindGame();
        gameClientbound = GameProtocols.CLIENTBOUND_TEMPLATE.bind(RegistryFriendlyByteBuf.decorator(registries));
        switch (args[0]) {
            case "stacks" -> writeStacks(Path.of(args[1]), Path.of(args[2]));
            case "forms" -> writeForms(Path.of(args[1]), Path.of(args[2]));
            case "check" -> check(Path.of(args[1]), Path.of(args[2]), Path.of(args[3]));
            default -> throw new IllegalArgumentException(args[0]);
        }
        System.exit(0);
    }

    /** The registries, tags and item defaults a server of this version runs with. */
    private static RegistryAccess load() throws Exception {
        PackRepository packs = ServerPacksSource.createVanillaTrustedRepository();
        WorldLoader.InitConfig config = new WorldLoader.InitConfig(
                new WorldLoader.PackConfig(packs, WorldDataConfiguration.DEFAULT, false, true),
                Commands.CommandSelection.DEDICATED, PermissionSet.ALL_PERMISSIONS);
        return WorldLoader.<Object, RegistryAccess>load(config,
                context -> new WorldLoader.DataLoadOutput<>(null, context.datapackDimensions()),
                (resources, managers, layers, cookie) -> {
                    bindDefaults(managers);
                    return layers.compositeAccess();
                }, Util.backgroundExecutor(), Runnable::run).get();
    }

    private static void bindDefaults(ReloadableServerResources managers) {
        for (String name : List.of("updateComponentsAndStaticRegistryTags", "updateStaticRegistryTags")) {
            try {
                ReloadableServerResources.class.getMethod(name).invoke(managers);
                return;
            } catch (NoSuchMethodException e) {
                // The other version's name.
            } catch (ReflectiveOperationException e) {
                throw new IllegalStateException(e);
            }
        }
        throw new IllegalStateException("no way to bind the tags");
    }

    /** The game protocol as a server reads it from an operator in creative, whom it lets send everything. */
    private static ProtocolInfo<?> bindGame() {
        GameProtocols.Context context = (GameProtocols.Context) Proxy.newProxyInstance(
                PacketCheck.class.getClassLoader(), new Class<?>[] {GameProtocols.Context.class},
                (proxy, method, arguments) -> true);
        return GameProtocols.SERVERBOUND_TEMPLATE.bind(RegistryFriendlyByteBuf.decorator(registries), context);
    }

    // ---- what the client is sent

    private static void writeStacks(Path list, Path out) throws Exception {
        try (PrintWriter file = new PrintWriter(Files.newBufferedWriter(out))) {
            RegistrySynchronization.packRegistries(registries.createSerializationContext(NbtOps.INSTANCE), registries, Set.of(),
                    (key, entries) -> file.println("configuration " + key.identifier() + " "
                            + encode(ConfigurationProtocols.CLIENTBOUND, new ClientboundRegistryDataPacket(key, entries))));
            int index = 0;
            for (Map.Entry<String, ItemStack> entry : stacks(list).entrySet()) {
                file.println("play " + entry.getKey().replace(' ', '_') + " " + encode(gameClientbound,
                        new ClientboundContainerSetSlotPacket(0, 1, index++ % 36 + 9, entry.getValue())));
            }
        }
    }

    /** Every item, every creative tab's stacks, every item's own components on a stick, and the list's stacks. */
    private static Map<String, ItemStack> stacks(Path list) throws Exception {
        Map<String, ItemStack> stacks = new LinkedHashMap<>();
        for (Item item : BuiltInRegistries.ITEM) {
            ItemStack stack = new ItemStack(item);
            if (!stack.isEmpty()) {
                stacks.put("item/" + name(item), stack);
            }
        }
        CreativeModeTabs.tryRebuildTabContents(FeatureFlags.DEFAULT_FLAGS, true, registries);
        int number = 0;
        for (CreativeModeTab tab : CreativeModeTabs.allTabs()) {
            for (ItemStack stack : tab.getDisplayItems()) {
                if (!stack.getComponentsPatch().isEmpty()) {
                    stacks.put("tab" + number++ + "/" + name(stack.getItem()), stack);
                }
            }
        }
        Map<String, Integer> kinds = new HashMap<>();
        Set<Object> seen = new java.util.HashSet<>();
        for (Item item : BuiltInRegistries.ITEM) {
            for (TypedDataComponent<?> component : new ItemStack(item).getComponents()) {
                String kind = String.valueOf(BuiltInRegistries.DATA_COMPONENT_TYPE.getKey(component.type())).replace("minecraft:", "");
                if (seen.add(kind + component.value()) && kinds.merge(kind, 1, Integer::sum) <= 12) {
                    ItemStack stick = new ItemStack(BuiltInRegistries.ITEM.getValue(net.minecraft.resources.Identifier.withDefaultNamespace("stick")), 3);
                    apply(stick, component);
                    stacks.put("stick/" + kind + "/" + name(item), stick);
                }
            }
        }
        ItemParser parser = new ItemParser(registries);
        for (String line : Files.readAllLines(list)) {
            if (line.isBlank() || line.startsWith("#")) {
                continue;
            }
            try {
                stacks.put("list/" + line, parse(parser, line));
            } catch (Exception e) {
                OUT.println("skipped " + line + ": " + (e.getCause() == null ? e : e.getCause()).getMessage());
            }
        }
        return stacks;
    }

    private static <T> void apply(ItemStack stack, TypedDataComponent<T> component) {
        stack.set(component.type(), component.value());
    }

    @SuppressWarnings("unchecked")
    private static ItemStack parse(ItemParser parser, String line) throws Exception {
        Object result = ItemParser.class.getMethod("parse", StringReader.class).invoke(parser, new StringReader(line));
        Holder<Item> item = (Holder<Item>) result.getClass().getMethod("item").invoke(result);
        return new ItemStack(item, 1, (DataComponentPatch) result.getClass().getMethod("components").invoke(result));
    }

    private static String name(Item item) {
        return BuiltInRegistries.ITEM.getKey(item).getPath();
    }

    @SuppressWarnings({"unchecked", "rawtypes"})
    private static String encode(ProtocolInfo<?> protocol, Packet<?> packet) {
        ByteBuf buf = Unpooled.buffer();
        ((ProtocolInfo) protocol).codec().encode(buf, packet);
        return ByteBufUtil.hexDump(buf);
    }

    /** Every component of the stacks `writeStacks` wrote, once. */
    private static void writeForms(Path sent, Path out) throws Exception {
        Set<String> seen = new java.util.HashSet<>();
        try (PrintWriter file = new PrintWriter(Files.newBufferedWriter(out))) {
            for (String line : Files.readAllLines(sent)) {
                String[] parts = line.split(" ", 3);
                if (!parts[0].equals("play")) {
                    continue;
                }
                ItemStack stack = ((ClientboundContainerSetSlotPacket) decode(gameClientbound, parts[2])).getItem();
                for (TypedDataComponent<?> component : stack.getComponentsPatch().split().added()) {
                    String form = form(stack, component.type());
                    if (seen.add(form)) {
                        file.println(form);
                    }
                }
            }
        }
    }

    private static <T> String form(ItemStack stack, net.minecraft.core.component.DataComponentType<T> kind) {
        T value = stack.get(kind);
        RegistryFriendlyByteBuf buf = new RegistryFriendlyByteBuf(Unpooled.buffer(), registries);
        kind.streamCodec().encode(buf, value);
        int hash = kind.codecOrThrow().encodeStart(registries.createSerializationContext(HashOps.CRC32C_INSTANCE), value)
                .getOrThrow().asInt();
        String saved = kind.codecOrThrow().encodeStart(registries.createSerializationContext(NbtOps.INSTANCE), value)
                .result().map(Object::toString).orElseGet(() -> json(stack, kind));
        String hex = ByteBufUtil.hexDump(buf);
        return name(kind) + "\t" + (hex.isEmpty() ? "-" : hex) + "\t" + hash + "\t" + saved;
    }

    // ---- what the client sent

    private static void check(Path sent, Path received, Path report) throws Exception {
        Map<String, ItemStack> stacks = new HashMap<>();
        for (String line : Files.readAllLines(sent)) {
            String[] parts = line.split(" ", 3);
            if (parts[0].equals("play")) {
                stacks.put(parts[1], ((ClientboundContainerSetSlotPacket) decode(gameClientbound, parts[2])).getItem());
            }
        }
        RegistryOps<com.google.common.hash.HashCode> hashOps = registries.createSerializationContext(HashOps.CRC32C_INSTANCE);
        HashedPatchMap.HashGenerator hashes = component -> component.encodeValue(hashOps)
                .getOrThrow(error -> new IllegalArgumentException("no hash for " + component + ": " + error)).asInt();

        Map<String, Integer> problems = new TreeMap<>();
        int read = 0;
        try (PrintWriter file = new PrintWriter(Files.newBufferedWriter(report))) {
            for (String line : Files.readAllLines(received)) {
                String[] parts = line.split(" ", 3);
                String problem = null;
                String seen = "";
                if (parts[2].isEmpty() || parts[2].startsWith("!")) {
                    problem = parts[2].isEmpty() ? "not sent" : parts[2].substring(1);
                } else {
                    try {
                        ProtocolInfo<?> protocol = protocol(parts[0]);
                        Packet<?> packet = decode(protocol, parts[2]);
                        String again = encode(protocol, packet);
                        if (!again.equals(parts[2])) {
                            problem = "vanilla writes it as " + again;
                        }
                        seen = describe(packet, 0);
                        ItemStack stack = stacks.get(parts[1]);
                        if (stack != null && packet instanceof ServerboundSetCreativeModeSlotPacket creative) {
                            problem = !ItemStack.matches(stack, creative.itemStack())
                                    ? "another stack: " + differences(stack, creative.itemStack()) : null;
                            seen = "";
                        } else if (stack != null && packet instanceof ServerboundContainerClickPacket click) {
                            problem = !click.carriedItem().matches(stack, hashes)
                                    ? "another hash: " + hashDifferences(stack, HashedStack.create(stack, hashes), click.carriedItem()) : null;
                            seen = "";
                        }
                    } catch (Exception | StackOverflowError e) {
                        Throwable cause = e;
                        while (cause.getCause() != null) {
                            cause = cause.getCause();
                        }
                        problem = "vanilla can't read it: " + e.getMessage() + " / " + cause;
                    }
                }
                ++read;
                if (problem != null) {
                    problems.merge(parts[0] + " " + kind(parts[1]), 1, Integer::sum);
                    file.println("BAD " + parts[0] + " " + parts[1] + ": " + problem);
                } else if (!seen.isEmpty()) {
                    file.println("ok  " + parts[0] + " " + parts[1] + ": " + seen);
                }
            }
        }
        OUT.println(read + " packets read, " + problems.values().stream().mapToInt(Integer::intValue).sum() + " bad");
        problems.forEach((name, count) -> OUT.println("  " + name + ": " + count));
    }

    private static String kind(String name) {
        int slash = name.indexOf('/');
        return slash < 0 ? name : name.substring(0, slash).replaceAll("[0-9]+$", "");
    }

    private static ProtocolInfo<?> protocol(String phase) {
        return switch (phase) {
            case "handshake" -> HandshakeProtocols.SERVERBOUND;
            case "status" -> StatusProtocols.SERVERBOUND;
            case "login" -> LoginProtocols.SERVERBOUND;
            case "configuration" -> ConfigurationProtocols.SERVERBOUND;
            case "play" -> gameServerbound;
            default -> throw new IllegalArgumentException(phase);
        };
    }

    /** As `PacketDecoder` does, which kicks for bytes left over. */
    @SuppressWarnings({"unchecked", "rawtypes"})
    private static Packet<?> decode(ProtocolInfo<?> protocol, String hex) {
        ByteBuf buf = Unpooled.wrappedBuffer(ByteBufUtil.decodeHexDump(hex));
        Packet<?> packet = (Packet<?>) ((ProtocolInfo) protocol).codec().decode(buf);
        if (buf.isReadable()) {
            throw new IllegalStateException(packet.type() + " leaves " + buf.readableBytes() + " bytes");
        }
        return packet;
    }

    private static String differences(Object wanted, Object got) {
        if (wanted instanceof ItemStack a && got instanceof ItemStack b) {
            return a.getCount() + " " + a.getItem() + " " + a.getComponentsPatch() + " <> "
                    + b.getCount() + " " + b.getItem() + " " + b.getComponentsPatch();
        }
        return wanted + " <> " + got;
    }

    /** The components the hashes of which differ, as vanilla's codecs write them. */
    private static String hashDifferences(ItemStack stack, HashedStack wanted, HashedStack got) {
        if (!(wanted instanceof HashedStack.ActualItem a) || !(got instanceof HashedStack.ActualItem b)
                || !a.item().equals(b.item()) || a.count() != b.count()) {
            return wanted + " <> " + got;
        }
        List<String> parts = new ArrayList<>();
        a.components().addedComponents().forEach((kind, hash) -> {
            Integer other = b.components().addedComponents().get(kind);
            if (!hash.equals(other)) {
                parts.add(name(kind) + (other == null ? " missing " : " ") + json(stack, kind));
            }
        });
        b.components().addedComponents().forEach((kind, hash) -> {
            if (!a.components().addedComponents().containsKey(kind)) {
                parts.add(name(kind) + " too many");
            }
        });
        if (!a.components().removedComponents().equals(b.components().removedComponents())) {
            parts.add("removed " + a.components().removedComponents() + " <> " + b.components().removedComponents());
        }
        return String.join("; ", parts);
    }

    private static String name(net.minecraft.core.component.DataComponentType<?> kind) {
        return String.valueOf(BuiltInRegistries.DATA_COMPONENT_TYPE.getKey(kind)).replace("minecraft:", "");
    }

    private static <T> String json(ItemStack stack, net.minecraft.core.component.DataComponentType<T> kind) {
        return kind.codecOrThrow().encodeStart(registries.createSerializationContext(com.mojang.serialization.JsonOps.INSTANCE),
                stack.get(kind)).result().map(Object::toString).orElse("?");
    }

    /** The packet's fields, for reading over. */
    private static String describe(Object value, int depth) {
        if (value == null || value instanceof Number || value instanceof Boolean || value instanceof Enum<?>
                || value instanceof Character || value instanceof java.util.UUID || depth > 4) {
            return String.valueOf(value);
        }
        if (value instanceof String text) {
            return '"' + text + '"';
        }
        if (value instanceof java.util.Optional<?> optional) {
            return optional.map(inner -> "some " + describe(inner, depth + 1)).orElse("none");
        }
        if (value instanceof Collection<?> list) {
            List<String> parts = new ArrayList<>();
            list.forEach(inner -> parts.add(describe(inner, depth + 1)));
            return parts.toString();
        }
        if (value.getClass().isArray()) {
            if (value instanceof byte[] bytes) {
                return bytes.length + " bytes " + ByteBufUtil.hexDump(bytes, 0, Math.min(bytes.length, 24))
                        + " " + new String(bytes, 0, Math.min(bytes.length, 24), StandardCharsets.UTF_8).replaceAll("[^ -~]", ".");
            }
            List<String> parts = new ArrayList<>();
            for (int i = 0; i < Array.getLength(value); ++i) {
                parts.add(describe(Array.get(value, i), depth + 1));
            }
            return parts.toString();
        }
        if (!value.getClass().getName().contains("Packet") && !value.getClass().isRecord()) {
            return String.valueOf(value);
        }
        List<String> parts = new ArrayList<>();
        for (Class<?> type = value.getClass(); type != null && type != Object.class; type = type.getSuperclass()) {
            for (Field field : type.getDeclaredFields()) {
                if (Modifier.isStatic(field.getModifiers())) {
                    continue;
                }
                try {
                    field.setAccessible(true);
                    parts.add(field.getName() + "=" + describe(field.get(value), depth + 1));
                } catch (ReflectiveOperationException e) {
                    parts.add(field.getName() + "=?");
                }
            }
        }
        return value.getClass().getSimpleName() + parts;
    }
}
