import com.mojang.brigadier.StringReader;
import io.netty.buffer.ByteBuf;
import io.netty.buffer.ByteBufUtil;
import io.netty.buffer.Unpooled;
import it.unimi.dsi.fastutil.ints.Int2ObjectMap;
import it.unimi.dsi.fastutil.ints.Int2ObjectOpenHashMap;
import java.io.PrintWriter;
import java.lang.reflect.Constructor;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.lang.reflect.Proxy;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.Random;
import java.util.Set;
import net.minecraft.SharedConstants;
import net.minecraft.commands.Commands;
import net.minecraft.commands.arguments.item.ItemParser;
import net.minecraft.core.Holder;
import net.minecraft.core.NonNullList;
import net.minecraft.core.RegistryAccess;
import net.minecraft.core.RegistrySynchronization;
import net.minecraft.core.component.DataComponentPatch;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.nbt.NbtOps;
import net.minecraft.network.HashedPatchMap;
import net.minecraft.network.HashedStack;
import net.minecraft.network.ProtocolInfo;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.network.protocol.Packet;
import net.minecraft.network.protocol.common.ClientboundUpdateTagsPacket;
import net.minecraft.network.protocol.configuration.ClientboundRegistryDataPacket;
import net.minecraft.network.protocol.configuration.ConfigurationProtocols;
import net.minecraft.network.protocol.game.ClientboundContainerSetSlotPacket;
import net.minecraft.network.protocol.game.ClientboundMerchantOffersPacket;
import net.minecraft.network.protocol.game.ClientboundUpdateRecipesPacket;
import net.minecraft.network.protocol.game.GameProtocols;
import net.minecraft.network.protocol.game.ServerboundContainerClickPacket;
import net.minecraft.resources.RegistryOps;
import net.minecraft.server.Bootstrap;
import net.minecraft.server.ReloadableServerResources;
import net.minecraft.server.WorldLoader;
import net.minecraft.server.packs.repository.PackRepository;
import net.minecraft.server.packs.repository.ServerPacksSource;
import net.minecraft.server.permissions.PermissionSet;
import net.minecraft.tags.TagNetworkSerialization;
import net.minecraft.util.HashOps;
import net.minecraft.util.RandomSource;
import net.minecraft.util.Util;
import net.minecraft.world.SimpleContainer;
import net.minecraft.world.entity.EntityType;
import net.minecraft.world.entity.player.Abilities;
import net.minecraft.world.entity.player.Inventory;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.flag.FeatureFlags;
import net.minecraft.world.inventory.AbstractContainerMenu;
import net.minecraft.world.inventory.AnvilMenu;
import net.minecraft.world.inventory.CrafterMenu;
import net.minecraft.world.inventory.InventoryMenu;
import net.minecraft.world.inventory.LoomMenu;
import net.minecraft.world.inventory.MenuType;
import net.minecraft.world.inventory.MerchantMenu;
import net.minecraft.world.inventory.Slot;
import net.minecraft.world.inventory.StonecutterMenu;
import net.minecraft.world.item.BundleItem;
import net.minecraft.world.item.Item;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.item.crafting.RecipeAccess;
import net.minecraft.world.item.crafting.RecipeManager;
import net.minecraft.world.item.crafting.SelectableRecipe;
import net.minecraft.world.item.crafting.StonecutterRecipe;
import net.minecraft.world.item.trading.ItemCost;
import net.minecraft.world.item.trading.MerchantOffer;
import net.minecraft.world.item.trading.MerchantOffers;
import net.minecraft.world.level.GameType;
import net.minecraft.world.level.WorldDataConfiguration;
import net.minecraft.world.phys.Vec3;

/**
 * Clicks about at random in every menu of one version, as its client has them
 * (its own menu classes on a stand-in level that is a client's), and writes
 * down the click packet each time: {@code MenuOracle OUT CASES SEED}.
 *
 * <pre>
 * configuration NAME HEX     the registries and the tags
 * play NAME HEX              the recipes
 * menu NAME key=value...     a new case: which menu, who clicks
 * slot N HEX                 what is in a slot (a `container_set_slot` frame)
 * carried HEX                what the cursor holds
 * offers HEX                 a merchant's
 * hover SLOT INDEX           a bundle's entry picked with the wheel
 * type "NAME"                the text in the anvil's field becomes this
 * rename "NAME"              what the anvil's screen sends then
 * click DROPS HEX            the packet, after DROPS stacks thrown out
 * </pre>
 */
public final class MenuOracle {
    /** Works a case's menu some other way than by clicks outright. */
    interface Hands {
        void play(AbstractContainerMenu menu, String name, Player player, int id, Random random, PrintWriter file) throws Exception;
    }

    static Hands hands;
    /** The one menu there is, a creative player's; or null for all of them. */
    static String only;
    /** What is told of each stack that is thrown out, besides counting it. */
    static Runnable whenDropped = () -> { };
    /** The stacks of the case, before anything is put anywhere. */
    static List<ItemStack> palette;
    private static final java.io.PrintStream OUT = System.out;
    static RegistryAccess registries;
    private static ReloadableServerResources managers;
    private static net.minecraft.core.LayeredRegistryAccess<net.minecraft.server.RegistryLayer> stacked;
    private static RecipeAccess recipes;
    private static Object fuel;
    private static Object brewing;
    private static boolean creative;
    private static final List<ItemStack> DROPS = new ArrayList<>();
    private static ProtocolInfo<?> serverbound;
    private static ProtocolInfo<?> clientbound;
    private static HashedPatchMap.HashGenerator hashes;
    private static ItemParser parser;
    private static FakeLevel level;
    private static Method clicked;
    private static Object[] inputs;

    // ---- what the stand-ins ask

    public static void dropped(ItemStack stack) {
        if (!stack.isEmpty()) {
            DROPS.add(stack.copy());
            whenDropped.run();
        }
    }

    public static Object provide(String name) {
        return switch (name) {
            case "recipeAccess" -> recipes;
            case "fuelValues" -> fuel;
            case "potionBrewing" -> brewing;
            case "enabledFeatures" -> FeatureFlags.DEFAULT_FLAGS;
            case "gameMode" -> creative ? GameType.CREATIVE : GameType.SURVIVAL;
            default -> throw new IllegalArgumentException(name);
        };
    }

    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        load();
        GameProtocols.Context context = (GameProtocols.Context) Proxy.newProxyInstance(
                MenuOracle.class.getClassLoader(), new Class<?>[] {GameProtocols.Context.class},
                (proxy, method, arguments) -> true);
        serverbound = GameProtocols.SERVERBOUND_TEMPLATE.bind(RegistryFriendlyByteBuf.decorator(registries), context);
        clientbound = GameProtocols.CLIENTBOUND_TEMPLATE.bind(RegistryFriendlyByteBuf.decorator(registries));
        RegistryOps<com.google.common.hash.HashCode> hashOps = registries.createSerializationContext(HashOps.CRC32C_INSTANCE);
        hashes = component -> component.encodeValue(hashOps)
                .getOrThrow(error -> new IllegalArgumentException("no hash for " + component + ": " + error)).asInt();
        parser = new ItemParser(registries);
        for (Method m : AbstractContainerMenu.class.getMethods()) {
            if (m.getName().equals("clicked") && m.getParameterCount() == 4) {
                clicked = m;
                inputs = m.getParameterTypes()[2].getEnumConstants();
            }
        }
        level = fake(FakeLevel.class);
        set(level, "random", RandomSource.create());
        for (String name : List.of("soundSeedGenerator", "threadSafeRandom")) {
            try {
                set(level, name, RandomSource.create());
            } catch (NoSuchFieldException e) {
                // The other version's name.
            }
        }
        set(level, "registryAccess", registries);

        int cases = Integer.parseInt(args[1]);
        Random random = new Random(Long.parseLong(args[2]));
        int bad = 0;
        try (PrintWriter file = new PrintWriter(Files.newBufferedWriter(Path.of(args[0])))) {
            head(file);
            List<String> menus = menus();
            for (int i = 0; i < cases; i++) {
                java.io.StringWriter text = new java.io.StringWriter();
                try {
                    play(menus.get(i % menus.size()), random, new PrintWriter(text, true));
                    file.print(text);
                } catch (Exception | LinkageError e) {
                    Throwable cause = e;
                    while (cause.getCause() != null) {
                        cause = cause.getCause();
                    }
                    if (bad++ < 5) {
                        OUT.println(menus.get(i % menus.size()) + ": " + cause);
                        for (int k = 0; k < Math.min(8, cause.getStackTrace().length); k++) {
                            OUT.println("    " + cause.getStackTrace()[k]);
                        }
                    }
                }
            }
        }
        OUT.println(cases + " cases, " + bad + " that threw");
        System.exit(0);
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
        RecipeManager manager = managers.getRecipeManager();
        manager.finalizeRecipeLoading(FeatureFlags.DEFAULT_FLAGS);
        // A client isn't told the recipe behind a stonecutter's button.
        List<SelectableRecipe.SingleInputEntry<StonecutterRecipe>> entries = new ArrayList<>();
        for (SelectableRecipe.SingleInputEntry<StonecutterRecipe> entry : manager.stonecutterRecipes().entries()) {
            entries.add(new SelectableRecipe.SingleInputEntry<>(entry.input(),
                    new SelectableRecipe<>(entry.recipe().optionDisplay(), Optional.empty())));
        }
        SelectableRecipe.SingleInputSet<StonecutterRecipe> stonecutting = new SelectableRecipe.SingleInputSet<>(entries);
        recipes = (RecipeAccess) Proxy.newProxyInstance(MenuOracle.class.getClassLoader(), new Class<?>[] {RecipeAccess.class},
                (proxy, method, arguments) -> method.getName().equals("stonecutterRecipes")
                        ? stonecutting : method.invoke(manager, arguments));
        fuel = make("net.minecraft.world.level.block.entity.FuelValues", "vanillaBurnTimes");
        brewing = make("net.minecraft.world.item.alchemy.PotionBrewing", "bootstrap");
    }

    /** A version's own table, where it still has one. */
    private static Object make(String type, String method) {
        try {
            for (Method m : Class.forName(type).getMethods()) {
                if (m.getName().equals(method)) {
                    Object[] arguments = new Object[m.getParameterCount()];
                    for (int i = 0; i < arguments.length; i++) {
                        arguments[i] = m.getParameterTypes()[i].isInstance(registries) ? registries : FeatureFlags.DEFAULT_FLAGS;
                    }
                    if (arguments.length <= 2) {
                        return m.invoke(null, arguments);
                    }
                }
            }
            return null;
        } catch (ClassNotFoundException e) {
            return null;
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
        }
    }

    private static void head(PrintWriter file) {
        RegistrySynchronization.packRegistries(registries.createSerializationContext(NbtOps.INSTANCE), registries, Set.of(),
                (key, entries) -> file.println("configuration " + key.identifier() + " "
                        + encode(ConfigurationProtocols.CLIENTBOUND, new ClientboundRegistryDataPacket(key, entries))));
        Map<?, ?> tags = new java.util.HashMap<>();
        try {
            for (Method m : TagNetworkSerialization.class.getMethods()) {
                if (m.getName().equals("serializeTagsToNetwork")) {
                    tags = (Map<?, ?>) m.invoke(null, stacked);
                }
            }
            for (Constructor<?> c : ClientboundUpdateTagsPacket.class.getConstructors()) {
                if (c.getParameterCount() == 1 && c.getParameterTypes()[0] == Map.class) {
                    file.println("configuration update_tags " + encode(ConfigurationProtocols.CLIENTBOUND, (Packet<?>) c.newInstance(tags)));
                }
            }
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
        }
        RecipeManager manager = managers.getRecipeManager();
        file.println("play update_recipes " + encode(clientbound, new ClientboundUpdateRecipesPacket(
                manager.getSynchronizedItemProperties(), manager.getSynchronizedStonecutterRecipes())));
    }

    @SuppressWarnings({"unchecked", "rawtypes"})
    private static String encode(ProtocolInfo<?> protocol, Packet<?> packet) {
        ByteBuf buf = Unpooled.buffer();
        ((ProtocolInfo) protocol).codec().encode(buf, packet);
        return ByteBufUtil.hexDump(buf);
    }

    // ---- stand-ins

    private static final sun.misc.Unsafe UNSAFE;

    static {
        try {
            Field f = sun.misc.Unsafe.class.getDeclaredField("theUnsafe");
            f.setAccessible(true);
            UNSAFE = (sun.misc.Unsafe) f.get(null);
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
        }
    }

    @SuppressWarnings("unchecked")
    static <T> T fake(Class<T> type) throws InstantiationException {
        return (T) UNSAFE.allocateInstance(type);
    }

    static void set(Object object, String name, Object value) throws ReflectiveOperationException {
        for (Class<?> c = object.getClass(); c != null; c = c.getSuperclass()) {
            for (Field f : c.getDeclaredFields()) {
                if (f.getName().equals(name)) {
                    f.setAccessible(true);
                    f.set(object, value);
                    return;
                }
            }
        }
        throw new NoSuchFieldException(name);
    }

    private static Object call(Object object, String name) throws ReflectiveOperationException {
        for (Class<?> c = object.getClass(); c != null; c = c.getSuperclass()) {
            for (Method m : c.getDeclaredMethods()) {
                if (m.getName().equals(name) && m.getParameterCount() == 0 && !m.isBridge()) {
                    m.setAccessible(true);
                    return m.invoke(object);
                }
            }
        }
        throw new NoSuchMethodException(name);
    }

    private static EntityType<?> type(String kind) {
        return BuiltInRegistries.ENTITY_TYPE.getValue(net.minecraft.resources.Identifier.withDefaultNamespace(kind));
    }

    private static Player player() throws ReflectiveOperationException {
        // A screen's is the client's own.
        Player player = (Player) fake(Class.forName(hands == null ? "FakePlayer" : "FakeLocalPlayer"));
        set(player, "level", level);
        set(player, "type", type("player"));
        set(player, "random", RandomSource.create());
        set(player, "position", Vec3.ZERO);
        Object equipment = call(player, "createEquipment");
        set(player, "equipment", equipment);
        for (Constructor<?> c : Inventory.class.getConstructors()) {
            set(player, "inventory", c.newInstance(player, equipment));
        }
        Abilities abilities = new Abilities();
        abilities.instabuild = creative;
        set(player, "abilities", abilities);
        InventoryMenu menu = new InventoryMenu(player.getInventory(), false, player);
        set(player, "inventoryMenu", menu);
        player.containerMenu = menu;
        return player;
    }

    private static <T extends net.minecraft.world.entity.LivingEntity> T mount(Class<T> type, String kind) throws ReflectiveOperationException {
        T mount = fake(type);
        set(mount, "level", level);
        set(mount, "type", type(kind));
        set(mount, "random", RandomSource.create());
        set(mount, "position", Vec3.ZERO);
        set(mount, "equipment", new net.minecraft.world.entity.EntityEquipment());
        return mount;
    }

    // ---- the menus

    private static List<String> menus() {
        if (only != null) {
            return List.of(only);
        }
        List<String> names = new ArrayList<>(List.of("inventory", "inventory", "crafting", "horse", "donkey", "donkey_chest", "llama_chest", "nautilus"));
        for (MenuType<?> type : BuiltInRegistries.MENU) {
            String name = BuiltInRegistries.MENU.getKey(type).getPath();
            if (!name.equals("lectern")) {
                names.add(name);
            }
        }
        return names;
    }

    static final List<String> PLAIN = List.of("stone", "cobblestone", "oak_planks", "stick", "ender_pearl", "egg",
            "bucket", "water_bucket", "lava_bucket", "honey_bottle", "diamond_sword", "diamond_sword[damage=100]",
            "iron_pickaxe[damage=5,enchantments={efficiency:3}]", "diamond_helmet", "iron_chestplate", "golden_leggings",
            "leather_boots", "elytra", "carved_pumpkin", "player_head", "shield", "totem_of_undying", "saddle",
            "diamond_horse_armor", "white_carpet", "shulker_box", "red_shulker_box", "bundle",
            "bundle[bundle_contents=[{id:\"minecraft:stone\",count:3}]]",
            "red_bundle[bundle_contents=[{id:\"minecraft:egg\",count:3},{id:\"minecraft:stone\",count:12}]]",
            "bundle[bundle_contents=[{id:\"minecraft:diamond_sword\",count:1}]]",
            "bundle[bundle_contents=[{id:\"minecraft:bundle\",count:1},{id:\"minecraft:stick\",count:9}]]",
            "stone[custom_name=\"Pebble\"]", "diamond[max_stack_size=1]", "stick[max_stack_size=99]", "paper[max_stack_size=16]",
            "stick[!max_stack_size]", "iron_helmet[enchantments={binding_curse:1}]", "iron_chestplate[enchantments={binding_curse:1}]",
            "stick[equippable={slot:head}]", "stone[equippable={slot:offhand}]", "glowstone_dust[equippable={slot:feet}]",
            "wolf_armor", "arrow", "cooked_beef");

    private static final Map<String, List<String>> SPECIAL = Map.ofEntries(
            Map.entry("furnace", List.of("coal", "charcoal", "lava_bucket", "bucket", "stick", "blaze_rod", "raw_iron", "sand", "beef", "kelp", "iron_sword", "oak_log", "bamboo")),
            Map.entry("brewing_stand", List.of("potion[potion_contents={potion:water}]", "splash_potion[potion_contents={potion:swiftness}]",
                    "lingering_potion[potion_contents={potion:awkward}]", "glass_bottle", "blaze_powder", "nether_wart", "redstone", "gunpowder",
                    "dragon_breath", "sugar", "fermented_spider_eye", "potion")),
            Map.entry("anvil", List.of("diamond", "iron_ingot", "diamond_pickaxe[damage=700]", "diamond_pickaxe[damage=1500,enchantments={efficiency:4}]",
                    "enchanted_book[stored_enchantments={sharpness:3}]", "enchanted_book[stored_enchantments={efficiency:4,unbreaking:2}]",
                    "enchanted_book[stored_enchantments={smite:5}]", "diamond_sword[enchantments={sharpness:3},damage=40]", "diamond_sword[enchantments={sharpness:3},repair_cost=7]",
                    "diamond_sword[custom_name=\"Old\"]", "iron_sword[damage=200]", "name_tag", "enchanted_book[stored_enchantments={infinity:1}]",
                    "bow[enchantments={mending:1}]", "bow", "elytra[damage=300]", "phantom_membrane", "shield[damage=100]", "oak_planks",
                    "diamond_pickaxe[damage=900,repair_cost=63]", "stone[repair_cost=2]", "iron_pickaxe[unbreakable={},damage=5]")),
            Map.entry("grindstone", List.of("diamond_sword[enchantments={sharpness:3},damage=40]", "diamond_sword[damage=1000]",
                    "diamond_sword[enchantments={vanishing_curse:1,looting:2},repair_cost=15]", "enchanted_book[stored_enchantments={sharpness:3}]",
                    "enchanted_book[stored_enchantments={binding_curse:1,mending:1}]", "iron_helmet[enchantments={binding_curse:1,protection:2},damage=30]",
                    "iron_helmet[damage=100]", "stick[enchantments={knockback:2}]", "bow[max_damage=500,damage=20]", "bow[damage=300]",
                    "book[enchantments={sharpness:1}]")),
            Map.entry("cartography_table", List.of("filled_map[map_id=3]", "filled_map[map_id=4]", "paper", "map", "glass_pane")),
            Map.entry("loom", List.of("white_banner", "red_banner[banner_patterns=[{pattern:\"minecraft:stripe_top\",color:\"blue\"}]]",
                    "black_banner[banner_patterns=[{pattern:\"minecraft:stripe_top\",color:\"blue\"},{pattern:\"minecraft:cross\",color:\"red\"},{pattern:\"minecraft:border\",color:\"red\"},{pattern:\"minecraft:creeper\",color:\"red\"},{pattern:\"minecraft:skull\",color:\"red\"},{pattern:\"minecraft:flower\",color:\"lime\"}]]",
                    "red_dye", "blue_dye", "bone_meal", "white_dye", "creeper_banner_pattern", "globe_banner_pattern", "field_masoned_banner_pattern")),
            Map.entry("stonecutter", List.of("stone", "granite", "sandstone", "copper_block", "cobblestone", "quartz_block")),
            Map.entry("enchantment", List.of("lapis_lazuli", "book", "diamond_sword", "lapis_lazuli[custom_name=\"L\"]", "book[custom_name=\"B\"]")),
            Map.entry("beacon", List.of("iron_ingot", "gold_ingot", "emerald", "diamond", "netherite_ingot", "copper_ingot")),
            Map.entry("smithing", List.of("netherite_upgrade_smithing_template", "sentry_armor_trim_smithing_template", "diamond_chestplate",
                    "iron_boots", "netherite_ingot", "redstone", "diamond", "diamond_sword[damage=3]", "quartz")),
            Map.entry("merchant", List.of("emerald", "wheat", "book", "emerald[custom_name=\"E\"]", "bread", "diamond_axe", "compass")),
            Map.entry("mount", List.of("saddle", "iron_horse_armor", "leather_horse_armor", "red_carpet", "white_carpet", "diamond_nautilus_armor", "copper_nautilus_armor", "chest")));

    private static List<String> special(String menu) {
        return switch (menu) {
            case "furnace", "blast_furnace", "smoker" -> SPECIAL.get("furnace");
            case "horse", "donkey", "donkey_chest", "llama_chest", "nautilus" -> SPECIAL.get("mount");
            case "smithing" -> SPECIAL.get("smithing");
            default -> SPECIAL.getOrDefault(menu, PLAIN);
        };
    }

    static ItemStack stack(String line) throws Exception {
        Object result = ItemParser.class.getMethod("parse", StringReader.class).invoke(parser, new StringReader(line));
        @SuppressWarnings("unchecked")
        Holder<Item> item = (Holder<Item>) result.getClass().getMethod("item").invoke(result);
        return new ItemStack(item, 1, (DataComponentPatch) result.getClass().getMethod("components").invoke(result));
    }

    static ItemStack random(List<ItemStack> palette, Random random) {
        ItemStack stack = palette.get(random.nextInt(palette.size())).copy();
        int max = stack.getMaxStackSize();
        int count = switch (random.nextInt(4)) {
            case 0 -> 1;
            case 1 -> max;
            case 2 -> Math.min(max, 1 + random.nextInt(4));
            default -> 1 + random.nextInt(max);
        };
        stack.setCount(count);
        return stack;
    }

    /** One case: a menu with things in it, and a few clicks. */
    private static void play(String name, Random random, PrintWriter file) throws Exception {
        creative = only != null || random.nextInt(5) == 0;
        Player player = player();
        player.experienceLevel = random.nextInt(3) == 0 ? 0 : random.nextInt(45);
        int id = name.equals("inventory") || only != null ? 0 : 1;
        Inventory inventory = player.getInventory();
        inventory.setSelectedSlot(random.nextInt(9));
        StringBuilder line = new StringBuilder("menu ").append(name).append(" creative=").append(creative ? 1 : 0)
                .append(" level=").append(player.experienceLevel).append(" selected=").append(inventory.getSelectedSlot());
        AbstractContainerMenu menu = open(name, id, player, random, line);
        player.containerMenu = menu;

        palette = new ArrayList<>();
        int kinds = 2 + random.nextInt(5);
        for (int i = 0; i < kinds; i++) {
            List<String> from = random.nextInt(3) == 0 ? PLAIN : special(name);
            try {
                palette.add(stack(from.get(random.nextInt(from.size()))));
            } catch (java.lang.reflect.InvocationTargetException e) {
                // An item or a component this version hasn't.
            }
        }
        if (palette.isEmpty()) {
            palette.add(new ItemStack(Items.STONE));
        }

        if (menu instanceof MerchantMenu merchant) {
            MerchantOffers offers = new MerchantOffers();
            int count = 1 + random.nextInt(4);
            for (int i = 0; i < count; i++) {
                ItemStack a = random(palette, random);
                ItemStack result = random(palette, random);
                Optional<ItemCost> b = random.nextBoolean() ? Optional.empty()
                        : Optional.of(new ItemCost(random(palette, random).getItem(), 1 + random.nextInt(3)));
                offers.add(new MerchantOffer(new ItemCost(a.getItem(), 1 + random.nextInt(Math.min(6, a.getMaxStackSize()))), b, result,
                        random.nextInt(3), 1 + random.nextInt(4), 1 + random.nextInt(5), 0.05F, random.nextInt(2)));
            }
            String hex = encode(clientbound, new ClientboundMerchantOffersPacket(id, offers, 1, 0, true, true));
            merchant.setOffers(offers);
            int hint = random.nextInt(count);
            merchant.setSelectionHint(hint);
            line.append(" hint=").append(hint);
            file.println(line);
            file.println("offers " + hex);
        } else if (menu instanceof AnvilMenu anvil) {
            file.println(line);
            renames = file;
            // `AnvilScreen.slotChanged` and `onNameChanged`.
            anvil.addSlotListener(new net.minecraft.world.inventory.ContainerListener() {
                @Override
                public void slotChanged(AbstractContainerMenu changed, int slot, ItemStack stack) {
                    if (slot == 0) {
                        typed(anvil, stack.isEmpty() ? "" : stack.getHoverName().getString());
                    }
                }

                @Override
                public void dataChanged(AbstractContainerMenu changed, int index, int value) {
                }
            });
        } else {
            file.println(line);
        }

        // As `handleContainerContent` fills it.
        int slots = menu.slots.size();
        double full = List.of(0.15, 0.4, 0.8, 1.0).get(random.nextInt(4));
        List<ItemStack> items = new ArrayList<>();
        for (int i = 0; i < slots; i++) {
            Slot slot = menu.getSlot(i);
            boolean own = !(slot.container instanceof Inventory);
            ItemStack stack = random.nextDouble() < (own ? Math.max(full, 0.6) : full) ? random(palette, random) : ItemStack.EMPTY;
            boolean result = !slot.mayPlace(new ItemStack(Items.STONE)) && !slot.mayPlace(stack);
            if (!stack.isEmpty() && !slot.mayPlace(stack) && !(result && own && random.nextInt(2) == 0)) {
                stack = ItemStack.EMPTY;
            }
            if (!stack.isEmpty() && own && slot.mayPlace(stack)) {
                stack.setCount(Math.min(stack.getCount(), slot.getMaxStackSize(stack)));
            }
            items.add(stack);
        }
        ItemStack carried = random.nextInt(2) == 0 ? random(palette, random) : ItemStack.EMPTY;
        for (int i = 0; i < slots; i++) {
            if (!items.get(i).isEmpty()) {
                file.println("slot " + i + " " + hex(items.get(i)));
            }
        }
        if (!carried.isEmpty()) {
            file.println("carried " + hex(carried));
        }
        menu.initializeContents(7, items.stream().map(ItemStack::copy).toList(), carried.copy());
        if (menu instanceof LoomMenu loom && random.nextInt(2) == 0 && !loom.getSelectablePatterns().isEmpty()) {
            int pick = random.nextInt(loom.getSelectablePatterns().size());
            loom.clickMenuButton(player, pick);
            file.println("button " + pick);
        }
        if (menu instanceof StonecutterMenu cutter && random.nextInt(2) == 0 && cutter.getNumberOfVisibleRecipes() > 0) {
            int pick = random.nextInt(cutter.getNumberOfVisibleRecipes());
            cutter.clickMenuButton(player, pick);
            file.println("button " + pick);
        }

        if (hands != null) {
            hands.play(menu, name, player, id, random, file);
            return;
        }
        int clicks = 1 + random.nextInt(6);
        for (int i = 0; i < clicks; i++) {
            if (menu instanceof AnvilMenu anvil && random.nextInt(3) == 0 && menu.getSlot(0).hasItem()) {
                String text = List.of("Old", "New", "Pebble", "Stone", "", " ").get(random.nextInt(6));
                file.println("type \"" + text + "\"");
                typed(anvil, text);
            }
            click(menu, player, id, random, file);
            // The wheel's pick goes with the mouse.
            for (Slot slot : menu.slots) {
                BundleItem.toggleSelectedItem(slot.getItem(), -1);
            }
            BundleItem.toggleSelectedItem(menu.getCarried(), -1);
        }
    }

    private static PrintWriter renames;

    /** `AnvilScreen.onNameChanged`. */
    private static void typed(AnvilMenu anvil, String text) {
        Slot input = anvil.getSlot(0);
        if (!input.hasItem()) {
            return;
        }
        String name = text;
        if (!input.getItem().has(net.minecraft.core.component.DataComponents.CUSTOM_NAME)
                && name.equals(input.getItem().getHoverName().getString())) {
            name = "";
        }
        if (anvil.setItemName(name)) {
            renames.println("rename \"" + name + "\"");
        }
    }

    private static AbstractContainerMenu open(String name, int id, Player player, Random random, StringBuilder line) throws Exception {
        Inventory inventory = player.getInventory();
        switch (name) {
            case "inventory", "creative" -> {
                return player.inventoryMenu;
            }
            case "horse" -> {
                return new net.minecraft.world.inventory.HorseInventoryMenu(id, inventory, new SimpleContainer(0), mount(FakeHorse.class, "horse"), 0);
            }
            case "donkey" -> {
                return new net.minecraft.world.inventory.HorseInventoryMenu(id, inventory, new SimpleContainer(0), mount(FakeDonkey.class, "donkey"), 0);
            }
            case "donkey_chest" -> {
                line.append(" columns=5");
                return new net.minecraft.world.inventory.HorseInventoryMenu(id, inventory, new SimpleContainer(15), mount(FakeDonkey.class, "donkey"), 5);
            }
            case "llama_chest" -> {
                int columns = 1 + random.nextInt(5);
                line.append(" columns=").append(columns);
                return new net.minecraft.world.inventory.HorseInventoryMenu(id, inventory, new SimpleContainer(3 * columns), mount(FakeLlama.class, "llama"), columns);
            }
            case "nautilus" -> {
                return new net.minecraft.world.inventory.NautilusInventoryMenu(id, inventory, new SimpleContainer(0), mount(FakeNautilus.class, "nautilus"), 0);
            }
            default -> {
                AbstractContainerMenu menu = BuiltInRegistries.MENU.getValue(net.minecraft.resources.Identifier.withDefaultNamespace(name)).create(id, inventory);
                if (menu instanceof CrafterMenu) {
                    int mask = random.nextInt(2) == 0 ? 0 : random.nextInt(512);
                    for (int i = 0; i < 9; i++) {
                        menu.setData(i, mask >> i & 1);
                    }
                    line.append(" disabled=").append(mask);
                }
                return menu;
            }
        }
    }

    static String hex(ItemStack stack) {
        return encode(clientbound, new ClientboundContainerSetSlotPacket(0, 1, 9, stack.copy()));
    }

    private static int slot(AbstractContainerMenu menu, Random random, boolean filled) {
        List<Integer> some = new ArrayList<>();
        for (Slot slot : menu.slots) {
            if (slot.isActive() && (!filled || slot.hasItem())) {
                some.add(slot.index);
                if (!(slot.container instanceof Inventory) && menu.slots.size() < 50) {
                    // A menu's own slots, and the armor, more often.
                    some.addAll(java.util.Collections.nCopies(4, slot.index));
                }
            }
        }
        return some.isEmpty() ? 0 : some.get(random.nextInt(some.size()));
    }

    private static final int PICKUP = 0, QUICK_MOVE = 1, SWAP = 2, CLONE = 3, THROW = 4, QUICK_CRAFT = 5, PICKUP_ALL = 6;

    private static void click(AbstractContainerMenu menu, Player player, int id, Random random, PrintWriter file) throws Exception {
        if (random.nextInt(4) == 0) {
            // The wheel over a bundle.
            for (Slot slot : menu.slots) {
                int shown = BundleItem.getNumberOfItemsToShow(slot.getItem());
                if (shown > 0 && random.nextInt(3) == 0) {
                    int pick = random.nextInt(shown);
                    BundleItem.toggleSelectedItem(slot.getItem(), pick);
                    file.println("hover " + slot.index + " " + pick);
                    break;
                }
            }
        }
        switch (random.nextInt(12)) {
            case 0, 1, 2 -> send(menu, player, id, slot(menu, random, random.nextInt(4) != 0), random.nextInt(2), PICKUP, file);
            case 3 -> send(menu, player, id, -999, random.nextInt(2), PICKUP, file);
            case 4, 5, 6 -> send(menu, player, id, slot(menu, random, random.nextInt(8) != 0), random.nextInt(2), QUICK_MOVE, file);
            case 7 -> send(menu, player, id, slot(menu, random, random.nextInt(3) != 0), random.nextInt(4) == 0 ? 40 : random.nextInt(9), SWAP, file);
            case 8 -> send(menu, player, id, slot(menu, random, true), 2, CLONE, file);
            case 9 -> send(menu, player, id, slot(menu, random, true), random.nextInt(2), THROW, file);
            case 10 -> send(menu, player, id, slot(menu, random, false), 0, PICKUP_ALL, file);
            default -> {
                ItemStack carried = menu.getCarried();
                if (carried.isEmpty()) {
                    return;
                }
                int kind = creative ? random.nextInt(3) : random.nextInt(2);
                // The slots `AbstractContainerScreen.mouseDragged` lets in.
                List<Integer> over = new ArrayList<>();
                int want = 1 + random.nextInt(6);
                for (int i = 0; i < 60 && over.size() < want; i++) {
                    Slot slot = menu.getSlot(slot(menu, random, false));
                    if ((carried.getCount() > over.size() || kind == 2) && AbstractContainerMenu.canItemQuickReplace(slot, carried, true)
                            && slot.mayPlace(carried) && menu.canDragTo(slot) && !over.contains(slot.index)) {
                        over.add(slot.index);
                    }
                }
                send(menu, player, id, -999, AbstractContainerMenu.getQuickcraftMask(0, kind), QUICK_CRAFT, file);
                for (int slot : over) {
                    send(menu, player, id, slot, AbstractContainerMenu.getQuickcraftMask(1, kind), QUICK_CRAFT, file);
                }
                send(menu, player, id, -999, AbstractContainerMenu.getQuickcraftMask(2, kind), QUICK_CRAFT, file);
            }
        }
    }

    /** `MultiPlayerGameMode.handleInventoryMouseClick` (`handleContainerInput`). */
    static void send(AbstractContainerMenu menu, Player player, int id, int slot, int button, int input, PrintWriter file) throws Exception {
        NonNullList<Slot> slots = menu.slots;
        List<ItemStack> before = new ArrayList<>(slots.size());
        for (Slot each : slots) {
            before.add(each.getItem().copy());
        }
        DROPS.clear();
        clicked.invoke(menu, slot, button, inputs[input], player);
        Int2ObjectMap<HashedStack> changed = new Int2ObjectOpenHashMap<>();
        for (int i = 0; i < slots.size(); i++) {
            ItemStack now = slots.get(i).getItem();
            if (!ItemStack.matches(before.get(i), now)) {
                changed.put(i, HashedStack.create(now, hashes));
            }
        }
        HashedStack carried = HashedStack.create(menu.getCarried(), hashes);
        for (Constructor<?> c : ServerboundContainerClickPacket.class.getConstructors()) {
            if (c.getParameterCount() == 7) {
                Packet<?> packet = (Packet<?>) c.newInstance(id, menu.getStateId(), (short) slot, (byte) button, inputs[input], changed, carried);
                file.println("click " + DROPS.size() + " " + encode(serverbound, packet));
                return;
            }
        }
        throw new IllegalStateException("no packet constructor: " + Arrays.toString(ServerboundContainerClickPacket.class.getConstructors()));
    }
}
