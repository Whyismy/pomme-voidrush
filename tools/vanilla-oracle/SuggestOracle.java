import com.google.gson.Gson;
import com.mojang.brigadier.CommandDispatcher;
import com.mojang.brigadier.ParseResults;
import com.mojang.brigadier.StringReader;
import com.mojang.brigadier.arguments.ArgumentType;
import com.mojang.brigadier.builder.ArgumentBuilder;
import com.mojang.brigadier.builder.LiteralArgumentBuilder;
import com.mojang.brigadier.builder.RequiredArgumentBuilder;
import com.mojang.brigadier.context.CommandContext;
import com.mojang.brigadier.suggestion.Suggestion;
import com.mojang.brigadier.suggestion.SuggestionProvider;
import com.mojang.brigadier.suggestion.Suggestions;
import com.mojang.brigadier.tree.ArgumentCommandNode;
import com.mojang.brigadier.tree.CommandNode;
import com.mojang.brigadier.tree.LiteralCommandNode;
import com.mojang.brigadier.tree.RootCommandNode;
import io.netty.buffer.ByteBuf;
import io.netty.buffer.ByteBufUtil;
import io.netty.buffer.Unpooled;
import java.io.PrintWriter;
import java.lang.reflect.Constructor;
import java.lang.reflect.Field;
import java.lang.reflect.InvocationHandler;
import java.lang.reflect.Method;
import java.lang.reflect.Proxy;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Collection;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Optional;
import java.util.Random;
import java.util.Set;
import java.util.concurrent.CompletableFuture;
import java.util.stream.Stream;
import net.minecraft.SharedConstants;
import net.minecraft.commands.CommandBuildContext;
import net.minecraft.commands.Commands;
import net.minecraft.commands.SharedSuggestionProvider;
import net.minecraft.commands.synchronization.SuggestionProviders;
import net.minecraft.core.HolderLookup;
import net.minecraft.core.Registry;
import net.minecraft.core.RegistryAccess;
import net.minecraft.core.RegistrySynchronization;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.core.registries.Registries;
import net.minecraft.nbt.NbtOps;
import net.minecraft.network.ProtocolInfo;
import net.minecraft.network.chat.SignableCommand;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.network.protocol.Packet;
import net.minecraft.network.protocol.common.ClientboundUpdateTagsPacket;
import net.minecraft.network.protocol.configuration.ClientboundRegistryDataPacket;
import net.minecraft.network.protocol.configuration.ConfigurationProtocols;
import net.minecraft.network.protocol.game.ClientboundCommandsPacket;
import net.minecraft.network.protocol.game.GameProtocols;
import net.minecraft.resources.Identifier;
import net.minecraft.resources.RegistryDataLoader;
import net.minecraft.resources.ResourceKey;
import net.minecraft.server.Bootstrap;
import net.minecraft.server.ReloadableServerResources;
import net.minecraft.server.WorldLoader;
import net.minecraft.server.packs.repository.PackRepository;
import net.minecraft.server.packs.repository.ServerPacksSource;
import net.minecraft.server.permissions.PermissionSet;
import net.minecraft.tags.TagNetworkSerialization;
import net.minecraft.util.Util;
import net.minecraft.world.flag.FeatureFlags;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.WorldDataConfiguration;

/**
 * Types commands about at random and writes down what one version's client
 * makes of each: what it asks the server and what it offers by itself
 * ({@code SuggestOracle OUT CASES SEED}).
 *
 * <pre>
 * configuration NAME HEX     the registries and the tags
 * play commands HEX          the server's commands, an operator's
 * sounds ["NAME",...]        the resource pack's
 * knows {...}                who is online and so on, from here on
 * type CURSOR "TEXT"         the text in the field and where the caret is
 * read CURSOR VALID [["NAME","VALUE"],...]
 *                            how far it is understood, whether it could be sent
 *                            and what of it would be signed
 * ask "TEXT"                 a request
 * offer START ["TEXT",...]   what is offered in place of START to the caret
 * </pre>
 */
public final class SuggestOracle {
    private static final java.io.PrintStream OUT = System.out;
    private static final Gson GSON = new com.google.gson.GsonBuilder().disableHtmlEscaping().create();
    private static RegistryAccess registries;
    private static ReloadableServerResources managers;
    private static net.minecraft.core.LayeredRegistryAccess<net.minecraft.server.RegistryLayer> stacked;
    /** What the client has of them. */
    private static RegistryAccess remote;

    // ---- what the client knows besides

    private static List<String> players;
    private static List<String> teams;
    private static String entity;
    private static int[] block;
    private static double[] point;
    private static Set<ResourceKey<Level>> levels;
    private static PermissionSet permissions;
    private static final List<Identifier> SOUNDS = List.of(Identifier.parse("minecraft:block.stone.hit"), Identifier.parse("minecraft:block.stone.break"),
            Identifier.parse("minecraft:entity.cow.ambient"), Identifier.parse("other:stone.cow"));
    private static final List<Identifier> EFFECTS = Stream.of("blur", "creeper", "entity_outline", "invert", "spider")
            .map(Identifier::withDefaultNamespace).toList();
    private static final List<String> ASKED = new ArrayList<>();

    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        load();
        Set<ResourceKey<?>> synced = new HashSet<>();
        RegistryDataLoader.SYNCHRONIZED_REGISTRIES.forEach(data -> synced.add(data.key()));
        List<Registry<?>> own = new ArrayList<>();
        BuiltInRegistries.REGISTRY.forEach(own::add);
        registries.registries().filter(entry -> synced.contains(entry.key())).forEach(entry -> own.add(entry.value()));
        remote = new RegistryAccess.ImmutableRegistryAccess(own);

        int cases = Integer.parseInt(args[1]);
        Random random = new Random(Long.parseLong(args[2]));
        try (PrintWriter file = new PrintWriter(Files.newBufferedWriter(Path.of(args[0])))) {
            head(file);
            CommandDispatcher<Object> dispatcher = commands(file);
            Object source = Proxy.newProxyInstance(SuggestOracle.class.getClassLoader(), new Class<?>[] {SharedSuggestionProvider.class}, SuggestOracle::answer);
            int asked = 0, offered = 0;
            for (int i = 0; i < cases; i++) {
                if (i % 50 == 0) {
                    know(random, file);
                }
                String text = write(random, dispatcher, source);
                int cursor = random.nextInt(6) == 0 ? 1 + random.nextInt(text.length()) : text.length();
                file.println("type " + cursor + " " + GSON.toJson(text));
                ASKED.clear();
                StringReader reader = new StringReader(text);
                reader.skip();
                ParseResults<Object> parse = dispatcher.parse(reader, source);
                List<List<String>> signed = new ArrayList<>();
                @SuppressWarnings({"unchecked", "rawtypes"})
                SignableCommand<?> signable = SignableCommand.of((ParseResults) parse);
                signable.arguments().forEach(argument -> signed.add(List.of(argument.name(), argument.value())));
                boolean valid = !parse.getReader().canRead() && parse.getExceptions().isEmpty() && parse.getContext().getLastChild().getCommand() != null;
                file.println("read " + parse.getReader().getCursor() + " " + (valid ? 1 : 0) + " " + GSON.toJson(signed));
                CompletableFuture<Suggestions> future = dispatcher.getCompletionSuggestions(parse, cursor);
                for (String ask : ASKED) {
                    file.println("ask " + GSON.toJson(ask));
                    asked++;
                }
                if (future.isDone()) {
                    Suggestions suggestions = future.join();
                    List<String> texts = new ArrayList<>();
                    for (Suggestion suggestion : suggestions.getList()) {
                        texts.add(suggestion.getText());
                    }
                    if (!texts.isEmpty()) {
                        if (suggestions.getRange().getEnd() != cursor) {
                            throw new IllegalStateException("offers up to " + suggestions.getRange() + " of " + text);
                        }
                        file.println("offer " + suggestions.getRange().getStart() + " " + GSON.toJson(texts));
                        offered++;
                    }
                }
            }
            OUT.println(cases + " commands, " + asked + " requests, " + offered + " offers");
        }
        System.exit(0);
    }

    // ---- the source

    private static Object answer(Object proxy, Method method, Object[] arguments) throws Throwable {
        switch (method.getName()) {
            case "getOnlinePlayerNames", "getCustomTabSuggestions", "getCustomTabSugggestions":
                return players;
            case "getSelectedEntities":
                return entity == null ? List.of() : List.of(entity);
            case "getAllTeams":
                return teams;
            case "getAvailableSounds":
                return SOUNDS.stream();
            case "getAvailablePostEffects":
                return EFFECTS.stream();
            case "levels":
                return levels;
            case "registryAccess":
                return remote;
            case "enabledFeatures":
                return FeatureFlags.DEFAULT_FLAGS;
            case "permissions":
                return permissions;
            case "customSuggestion":
                return ask((CommandContext<?>) arguments[0]);
            case "getRelevantCoordinates":
                if (block != null) {
                    return List.of(new SharedSuggestionProvider.TextCoordinates("" + block[0], "" + block[1], "" + block[2]));
                }
                break;
            case "getAbsoluteCoordinates":
                if (block != null) {
                    return List.of(new SharedSuggestionProvider.TextCoordinates(pretty(point[0]), pretty(point[1]), pretty(point[2])));
                }
                break;
            case "suggestRegistryElements":
                if (arguments[0] instanceof ResourceKey<?> key) {
                    return registry(proxy, key, arguments);
                }
                break;
            case "hashCode":
                return 1;
            case "equals":
                return proxy == arguments[0];
            case "toString":
                return "source";
            default:
        }
        return InvocationHandler.invokeDefault(proxy, method, arguments);
    }

    private static String pretty(double value) {
        return String.format(Locale.ROOT, "%.2f", value);
    }

    private static CompletableFuture<Suggestions> ask(CommandContext<?> context) {
        ASKED.add(context.getInput());
        return new CompletableFuture<>();
    }

    /** `ClientSuggestionProvider.suggestRegistryElements`. */
    @SuppressWarnings({"unchecked", "rawtypes"})
    private static Object registry(Object proxy, ResourceKey<?> key, Object[] arguments) throws Throwable {
        Optional<?> found = remote.lookup((ResourceKey) key);
        if (found.isEmpty()) {
            return ask((CommandContext<?>) arguments[3]);
        }
        for (Method each : SharedSuggestionProvider.class.getMethods()) {
            if (each.getName().equals("suggestRegistryElements") && each.isDefault() && each.getParameterTypes()[0] == HolderLookup.class) {
                Object[] passed = new Object[each.getParameterCount()];
                passed[0] = found.get();
                passed[1] = arguments[1];
                passed[2] = arguments[2];
                if (passed.length > 3) {
                    passed[3] = arguments[4];
                }
                InvocationHandler.invokeDefault(proxy, each, passed);
                return ((com.mojang.brigadier.suggestion.SuggestionsBuilder) arguments[2]).buildFuture();
            }
        }
        throw new NoSuchMethodException("suggestRegistryElements");
    }

    private static void know(Random random, PrintWriter file) {
        List<String> names = List.of("Steve", "alex_99", "Notch", "jeb_", "Dinnerbone", "Alexandra", "x", "Player.Two");
        players = new ArrayList<>(names.subList(0, random.nextInt(names.size() + 1)));
        teams = random.nextInt(4) == 0 ? List.of() : List.of("red", "Blue_team", "zz.top", "red_2");
        entity = null;
        block = null;
        point = null;
        int looks = random.nextInt(3);
        if (looks == 0) {
            entity = "dd12be42-52a9-4a91-a8a1-11c01849e498";
        } else if (looks == 1) {
            block = new int[] {random.nextInt(200) - 100, random.nextInt(300) - 60, random.nextInt(200) - 100};
            point = new double[] {block[0] + random.nextInt(1001) / 1000.0, block[1] + random.nextInt(1001) / 1000.0, block[2] + 0.125};
        }
        levels = new java.util.LinkedHashSet<>(List.of(Level.OVERWORLD, Level.NETHER));
        if (random.nextBoolean()) {
            levels.add(ResourceKey.create(Registries.DIMENSION, Identifier.parse("other:nether_two")));
        }
        boolean operator = random.nextInt(3) != 0;
        permissions = operator ? PermissionSet.ALL_PERMISSIONS : PermissionSet.NO_PERMISSIONS;
        Map<String, Object> all = new java.util.LinkedHashMap<>();
        all.put("players", players);
        all.put("teams", teams);
        all.put("entity", entity);
        all.put("block", block);
        all.put("point", point);
        List<String> worlds = new ArrayList<>();
        levels.forEach(level -> worlds.add(level.identifier().toString()));
        all.put("levels", worlds);
        all.put("operator", operator);
        file.println("knows " + new com.google.gson.GsonBuilder().serializeNulls().create().toJson(all));
    }

    // ---- the commands

    private static CommandDispatcher<Object> commands(PrintWriter file) throws Exception {
        CommandBuildContext context = CommandBuildContext.simple(registries, FeatureFlags.DEFAULT_FLAGS);
        Commands commands = new Commands(Commands.CommandSelection.DEDICATED, context);
        Field inspector = Commands.class.getDeclaredField("COMMAND_NODE_INSPECTOR");
        inspector.setAccessible(true);
        ProtocolInfo<?> clientbound = GameProtocols.CLIENTBOUND_TEMPLATE.bind(RegistryFriendlyByteBuf.decorator(registries));
        @SuppressWarnings({"unchecked", "rawtypes"})
        ClientboundCommandsPacket sent = new ClientboundCommandsPacket((RootCommandNode) commands.getDispatcher().getRoot(),
                (ClientboundCommandsPacket.NodeInspector) inspector.get(null));
        ByteBuf buf = encode(clientbound, sent);
        file.println("play commands " + ByteBufUtil.hexDump(buf));
        file.println("sounds " + GSON.toJson(SOUNDS.stream().map(Identifier::toString).toList()));
        // As it comes out at the other end.
        ClientboundCommandsPacket packet = (ClientboundCommandsPacket) clientbound.codec().decode(buf);
        return new CommandDispatcher<>(packet.getRoot(CommandBuildContext.simple(remote, FeatureFlags.DEFAULT_FLAGS), new ClientboundCommandsPacket.NodeBuilder<Object>() {
            @Override
            public ArgumentBuilder<Object, ?> createLiteral(String name) {
                return LiteralArgumentBuilder.literal(name);
            }

            @Override
            @SuppressWarnings({"unchecked", "rawtypes"})
            public ArgumentBuilder<Object, ?> createArgument(String name, ArgumentType<?> type, Identifier provider) {
                RequiredArgumentBuilder<Object, ?> builder = RequiredArgumentBuilder.argument(name, type);
                if (provider != null) {
                    builder.suggests((SuggestionProvider) SuggestionProviders.getProvider(provider));
                }
                return builder;
            }

            @Override
            public ArgumentBuilder<Object, ?> configure(ArgumentBuilder<Object, ?> builder, boolean executes, boolean restricted) {
                if (executes) {
                    builder.executes(c -> 0);
                }
                return builder;
            }
        }));
    }

    private static final Map<String, List<String>> SAMPLES = Map.ofEntries(
            Map.entry("EntityArgument", List.of("@", "@a", "@e[", "@e[type=", "@e[type=!", "@e[type=#", "@e[type=!#sk", "@e[type=minecraft:cow,", "@e[type=!cow,type=",
                    "@a[gamemode=cre", "@a[gamemode=!survival,", "@a[gamemode=!survival,gamemode=", "@a[gamemode=creative,gam", "@e[sort=near", "@e[limit=1,sort=", "@e[sort=random,",
                    "@p[name=Steve]", "@e[distance=..5,level=3..,x=1,dy=4.5,x_rotation=-10..20]", "@e[distance=..5,level=3..,x=1,dy=4.5,x_rotation=-10..20,",
                    "@e[tag=foo,tag=!bar,team=red,scores={a=1..,b=..3},", "@e[advancements={minecraft:story/root=true,foo={bar=false}},nbt={a:1b,b:\"x]\"},predicate=foo:bar,",
                    "@e[type=#minecraft:skeletons,type=", "@s[", "@s[limit", "@s[s", "@x", "Ste", "steve", "aL", "dd12be42-52a9-4a91-a8a1-11c01849e498", "dd", "@e[ type = cow , ",
                    "@e[ty", "@e[name=!\"a b\",", "@n[type=", "@r[", "@e[foo=", "@e[limit=0,", "@e[distance=-1..,", "@e[type", "@e[type ", "@e[team=!red,team=", "@e[team=red,team",
                    "\"Steve\"", "\"a b\"", "a_name_that_is_much_too_long")),
            Map.entry("BlockStateArgument", List.of("stone", "sto", "minecraft:oak_l", "oak_log[", "oak_log[axis", "oak_log[axis=", "minecraft:oak_log[axis=", "oak_log[axis=x", "oak_log[axis=x]",
                    "oak_stairs[facing=north,", "oak_stairs[facing=north,half=", "oak_stairs[foo", "oak_stairs[foo=", "oak_stairs[facing=up", "chest", "chest[", "chest{", "chest[facing=east]", "chest[facing=east]{",
                    "chest{a:1}", "#", "#minecraft:logs", "#minecraft:logs[", "#logs[axis=", "#logs[axis=x,", "#logs[axis=x", "#minecraft:beds", "lever[powered=tr", "redstone_wire[power=1", "redstone_wire[power=",
                    "nothing_at_all", "oak_log[ axis = x , ", "oak_stairs[facing=north,facing=")),
            Map.entry("ItemArgument", List.of("stick", "sti", "minecraft:sti", "stick[", "stick[dam", "stick[damage", "stick[damage=", "stick[damage=3", "stick[damage=3,", "stick[!", "stick[!dam", "stick[!damage",
                    "stick[!damage,", "stick[minecraft:damage=3]", "stick[custom_name=\"a b\",", "stick[custom_name=\"a b\"]", "nothing_at_all", "stick[foo", "stick[foo=", "stick[enchantments={sharpness:5},",
                    "stick[damage=3,damage=4", "stick[ damage = 3 ,")),
            Map.entry("ItemPredicateArgument", List.of("stick", "minecraft:sti", "*", "#", "#minecraft:logs", "stick[", "*[damage", "*[damage=3]", "stick[damage~{", "stick[count=3,")),
            Map.entry("Vec3Argument", List.of("", "~", "~ ", "~ ~", "~ ~ ", "~ ~ ~", "1", "1 ", "1 2", "1 2 ", "1 2 3", "^", "^ ", "^ ^", "^ ^ ", "^ ^ ^", "^1 ^", "~1 ~-2.5 ", "1.5 2 3", "~ ^", "-", "a")),
            Map.entry("Vec2Argument", List.of("", "~", "~ ", "~ ~", "1", "1 ", "1 2", "^", "^ ", "1.5 2", "a")),
            Map.entry("TimeArgument", List.of("", "1", "1d", "0.5", "10s", "5x", "-1", "1.", "t")),
            Map.entry("IdentifierArgument", List.of("minecraft:stone", "sto", "a:", "foo:bar/baz", "block.stone", "stone.c", "COW", "minecraft:c")),
            Map.entry("ResourceArgument", List.of("minecraft:sharpness", "sha", "minecraft:", "swift", "a", "min", "COW", "cow", "minecraft:generic.max_health", "minecraft:max_health")),
            Map.entry("ResourceOrTagArgument", List.of("minecraft:plains", "#", "#minecraft:is_", "pla", "#is_o", "a", "minecraft:arrow")),
            Map.entry("ParticleArgument", List.of("flame", "minecraft:fl", "dust", "dust{", "dust{color:[1,0,0],scale:1}", "block{block_state:\"stone\"}", "a")),
            Map.entry("CompoundTagArgument", List.of("{", "{}", "{a:1b}", "{a:\"b c\"}", "{a:")),
            Map.entry("ComponentArgument", List.of("\"hi\"", "{text:\"a b\"}", "{", "hi", "[\"a\"]")),
            Map.entry("ObjectiveCriteriaArgument", List.of("dummy", "du", "minecraft.custom:minecraft.jump", "minecraft.mined:minecraft.sto", "teamkill.", "killedByTeam.d", "minecraft.cust")),
            Map.entry("SlotArgument", List.of("armor.", "container.1", "hotbar", "weapon.mainhand", "horse.4")),
            Map.entry("SlotsArgument", List.of("armor.", "armor.*", "container.*", "hotbar.*", "weapon")),
            Map.entry("OperationArgument", List.of("=", "+=", "%", "<", "><", "")),
            Map.entry("ScoreboardSlotArgument", List.of("list", "side", "sidebar.team.", "sidebar.team.dark_", "below_name")),
            Map.entry("GameModeArgument", List.of("creative", "s", "sp", "SURV")),
            Map.entry("DimensionArgument", List.of("minecraft:overworld", "the", "other:n", "nether")),
            Map.entry("MessageArgument", List.of("hello", "hello there", "hi @a how", "@p[", "@e[type=")));
    private static final Map<String, String> LIKE = Map.ofEntries(Map.entry("GameProfileArgument", "EntityArgument"), Map.entry("ScoreHolderArgument", "EntityArgument"),
            Map.entry("BlockPredicateArgument", "BlockStateArgument"), Map.entry("BlockPosArgument", "Vec3Argument"), Map.entry("ColumnPosArgument", "Vec2Argument"),
            Map.entry("RotationArgument", "Vec2Argument"), Map.entry("ResourceKeyArgument", "ResourceArgument"), Map.entry("ResourceSelectorArgument", "ResourceArgument"),
            Map.entry("ResourceOrTagKeyArgument", "ResourceOrTagArgument"), Map.entry("NbtTagArgument", "CompoundTagArgument"), Map.entry("StyleArgument", "ComponentArgument"));

    private static String write(Random random, CommandDispatcher<Object> dispatcher, Object source) {
        StringBuilder text = new StringBuilder("/");
        CommandNode<Object> node = dispatcher.getRoot();
        while (true) {
            if (node.getRedirect() != null) {
                node = node.getRedirect();
            }
            List<CommandNode<Object>> children = new ArrayList<>(node.getChildren());
            if (children.isEmpty()) {
                break;
            }
            List<CommandNode<Object>> arguments = children.stream().filter(child -> child instanceof ArgumentCommandNode).toList();
            CommandNode<Object> child = !arguments.isEmpty() && random.nextInt(2) == 0 ? arguments.get(random.nextInt(arguments.size())) : children.get(random.nextInt(children.size()));
            if (child instanceof ArgumentCommandNode<Object, ?> argument) {
                text.append(sample(random, argument.getType(), source));
            } else {
                String name = ((LiteralCommandNode<Object>) child).getLiteral();
                text.append(random.nextInt(30) == 0 ? name.toUpperCase(Locale.ROOT) : name);
            }
            if (random.nextInt(6) == 0) {
                break;
            }
            text.append(' ');
            if (random.nextInt(8) == 0) {
                break;
            }
            node = child;
        }
        if (random.nextInt(4) == 0) {
            text.setLength(1 + random.nextInt(text.length()));
        }
        if (random.nextInt(15) == 0) {
            text.insert(1 + random.nextInt(text.length()), List.of(" ", "\"", "x", ",", "=", "[", ":", "é").get(random.nextInt(8)));
        }
        if (text.length() > 200) {
            text.setLength(200);
        }
        return text.toString();
    }

    /** More often than not one that is right. */
    private static String sample(Random random, ArgumentType<?> type, Object source) {
        String sample = sample(random, type);
        for (int tries = random.nextInt(4) == 0 ? 0 : 8; tries > 0; tries--) {
            StringReader reader = new StringReader(sample);
            try {
                type.parse(reader, source);
                if (!reader.canRead() && !sample.isEmpty()) {
                    return sample;
                }
            } catch (com.mojang.brigadier.exceptions.CommandSyntaxException e) {
                // Another, then.
            }
            sample = sample(random, type);
        }
        return sample;
    }

    private static String sample(Random random, ArgumentType<?> type) {
        String name = type.getClass().getSimpleName();
        List<String> samples = SAMPLES.get(LIKE.getOrDefault(name, name));
        List<String> examples = new ArrayList<>(type.getExamples());
        if (samples != null && (examples.isEmpty() || random.nextInt(5) != 0)) {
            return samples.get(random.nextInt(samples.size()));
        }
        if (examples.isEmpty() || random.nextInt(8) == 0) {
            return List.of("a", "1", "true", "foo", "b c", "tr", "").get(random.nextInt(7));
        }
        return examples.get(random.nextInt(examples.size()));
    }

    // ---- the version's data

    private static void load() throws Exception {
        PackRepository packs = ServerPacksSource.createVanillaTrustedRepository();
        WorldLoader.InitConfig config = new WorldLoader.InitConfig(
                new WorldLoader.PackConfig(packs, WorldDataConfiguration.DEFAULT, false, true),
                Commands.CommandSelection.DEDICATED, PermissionSet.ALL_PERMISSIONS);
        registries = WorldLoader.<Object, RegistryAccess>load(config,
                context -> new WorldLoader.DataLoadOutput<>(null, context.datapackDimensions()),
                (resources, loaded, layers, cookie) -> {
                    managers = loaded;
                    stacked = layers;
                    for (String name : List.of("updateComponentsAndStaticRegistryTags", "updateStaticRegistryTags")) {
                        try {
                            ReloadableServerResources.class.getMethod(name).invoke(loaded);
                            break;
                        } catch (NoSuchMethodException e) {
                            // The other version's name.
                        } catch (ReflectiveOperationException e) {
                            throw new IllegalStateException(e);
                        }
                    }
                    return layers.compositeAccess();
                }, Util.backgroundExecutor(), Runnable::run).get();
    }

    private static void head(PrintWriter file) throws ReflectiveOperationException {
        RegistrySynchronization.packRegistries(registries.createSerializationContext(NbtOps.INSTANCE), registries, Set.of(),
                (key, entries) -> file.println("configuration " + key.identifier() + " "
                        + ByteBufUtil.hexDump(encode(ConfigurationProtocols.CLIENTBOUND, new ClientboundRegistryDataPacket(key, entries)))));
        Map<?, ?> tags = Map.of();
        for (Method m : TagNetworkSerialization.class.getMethods()) {
            if (m.getName().equals("serializeTagsToNetwork")) {
                tags = (Map<?, ?>) m.invoke(null, stacked);
            }
        }
        for (Constructor<?> c : ClientboundUpdateTagsPacket.class.getConstructors()) {
            if (c.getParameterCount() == 1 && c.getParameterTypes()[0] == Map.class) {
                file.println("configuration update_tags " + ByteBufUtil.hexDump(encode(ConfigurationProtocols.CLIENTBOUND, (Packet<?>) c.newInstance(tags))));
            }
        }
    }

    @SuppressWarnings({"unchecked", "rawtypes"})
    private static ByteBuf encode(ProtocolInfo<?> protocol, Packet<?> packet) {
        ByteBuf buf = Unpooled.buffer();
        ((ProtocolInfo) protocol).codec().encode(buf, packet);
        return buf;
    }
}
