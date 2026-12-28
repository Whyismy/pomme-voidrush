import com.google.gson.Gson;
import com.google.gson.GsonBuilder;
import io.netty.buffer.ByteBufUtil;
import io.netty.buffer.Unpooled;
import java.io.PrintWriter;
import java.lang.reflect.Proxy;
import java.nio.ByteBuffer;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.KeyPair;
import java.security.KeyPairGenerator;
import java.time.Instant;
import java.util.ArrayList;
import java.util.List;
import java.util.Optional;
import java.util.Random;
import java.util.UUID;
import net.minecraft.SharedConstants;
import net.minecraft.commands.arguments.ArgumentSignatures;
import net.minecraft.core.RegistryAccess;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.network.ProtocolInfo;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.network.chat.LastSeenMessages;
import net.minecraft.network.chat.LastSeenMessagesTracker;
import net.minecraft.network.chat.LocalChatSession;
import net.minecraft.network.chat.MessageSignature;
import net.minecraft.network.chat.SignedMessageBody;
import net.minecraft.network.chat.SignedMessageChain;
import net.minecraft.network.protocol.Packet;
import net.minecraft.network.protocol.game.GameProtocols;
import net.minecraft.network.protocol.game.ServerboundChatAckPacket;
import net.minecraft.network.protocol.game.ServerboundChatCommandPacket;
import net.minecraft.network.protocol.game.ServerboundChatCommandSignedPacket;
import net.minecraft.network.protocol.game.ServerboundChatPacket;
import net.minecraft.network.protocol.game.ServerboundChatSessionUpdatePacket;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.entity.player.ProfileKeyPair;
import net.minecraft.world.entity.player.ProfilePublicKey;

/**
 * Chats at random with a key of its own making and writes down what one
 * version's client sends ({@code ChatOracle OUT LOGINS SEED}). The tracker of
 * the messages seen, the chain of signatures and the packets are the game's;
 * what {@code ClientPacketListener} does between them is done here as it does.
 *
 * <pre>
 * key PLAYER EXPIRES PRIVATE PUBLIC SIGNATURE   the player's, in hex
 * login NUMBER               a new connection, from here on
 * session ID                 its key came: from now on it signs
 * seen NUMBER SHOWN          a message of another player's was handled, the
 *                            signature of which is NUMBER 64 times over
 * deleted NUMBER             one was deleted
 * ack                        it acknowledges what it saw
 * chat MILLIS SALT "TEXT"    it says something
 * command MILLIS SALT "/TEXT" [["NAME","VALUE"],...]
 *                            it sends a command that has these to sign
 * sent HEX                   what came of the line before
 * </pre>
 */
public final class ChatOracle {
    private static final Gson GSON = new GsonBuilder().disableHtmlEscaping().create();
    private static final String[] WORDS = {"hello", "é", "\uD83D\uDE00", "§a", "ß", " ", "漢字", "\"quoted\"", "\\", "0", "the quick brown fox", "\u200b", "&<>"};
    private static ProtocolInfo<?> protocol;
    private static PrintWriter file;

    private static LastSeenMessagesTracker lastSeen;
    private static SignedMessageChain.Encoder encoder;

    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        GameProtocols.Context context = (GameProtocols.Context) Proxy.newProxyInstance(
                ChatOracle.class.getClassLoader(), new Class<?>[] {GameProtocols.Context.class}, (proxy, method, given) -> true);
        RegistryAccess registries = RegistryAccess.fromRegistryOfRegistries(BuiltInRegistries.REGISTRY);
        protocol = GameProtocols.SERVERBOUND_TEMPLATE.bind(RegistryFriendlyByteBuf.decorator(registries), context);

        int logins = Integer.parseInt(args[1]);
        Random random = new Random(Long.parseLong(args[2]));
        KeyPairGenerator generator = KeyPairGenerator.getInstance("RSA");
        generator.initialize(2048);
        KeyPair pair = generator.generateKeyPair();
        byte[] signature = new byte[512];
        random.nextBytes(signature);
        Instant expires = Instant.ofEpochMilli(1_900_000_000_123L);
        ProfileKeyPair keys = new ProfileKeyPair(pair.getPrivate(),
                new ProfilePublicKey(new ProfilePublicKey.Data(expires, pair.getPublic(), signature)), expires);
        UUID player = new UUID(random.nextLong(), random.nextLong());

        int sent = 0;
        try (PrintWriter out = new PrintWriter(Files.newBufferedWriter(Path.of(args[0])))) {
            file = out;
            file.println(String.join(" ", "key", player.toString(), Long.toString(expires.toEpochMilli()), hex(pair.getPrivate().getEncoded()),
                    hex(pair.getPublic().getEncoded()), hex(signature)));
            for (int i = 0; i < logins; i++) {
                sent += play(i, random, player, keys);
            }
        }
        System.out.println(logins + " logins, " + sent + " packets");
    }

    private static int packets;

    private static int play(int login, Random random, UUID player, ProfileKeyPair keys) throws Exception {
        packets = 0;
        file.println("login " + login);
        lastSeen = new LastSeenMessagesTracker(20);
        encoder = SignedMessageChain.Encoder.UNSIGNED;
        int keyComes = random.nextInt(4) == 0 ? -1 : random.nextInt(8);
        int next = random.nextInt();
        for (int step = 0; step < 40; step++) {
            if (step == keyComes || step > 20 && random.nextInt(60) == 0) {
                LocalChatSession session = new LocalChatSession(new UUID(random.nextLong(), random.nextLong()), keys);
                file.println("session " + session.sessionId());
                encoder = session.createMessageEncoder(player);
                send(new ServerboundChatSessionUpdatePacket(session.asRemote().asData()));
                continue;
            }
            switch (random.nextInt(9)) {
                case 0, 1, 2 -> {
                    // Now and then so many that they are acknowledged at once.
                    int count = random.nextInt(8) == 0 ? 60 + random.nextInt(30) : 1 + random.nextInt(6);
                    for (int i = 0; i < count; i++) {
                        // Some come twice.
                        next += random.nextInt(12) == 0 ? 0 : 1;
                        boolean shown = random.nextInt(5) != 0;
                        file.println("seen " + next + " " + shown);
                        if (lastSeen.addPending(signature(next), shown) && lastSeen.offset() > 64) {
                            acknowledge();
                        }
                    }
                }
                case 3 -> {
                    int number = next - random.nextInt(25);
                    file.println("deleted " + number);
                    lastSeen.ignorePending(signature(number));
                }
                case 4 -> {
                    file.println("ack");
                    acknowledge();
                }
                case 5 -> command(random);
                default -> chat(random);
            }
        }
        return packets;
    }

    private static void acknowledge() {
        int offset = lastSeen.getAndClearOffset();
        if (offset > 0) {
            send(new ServerboundChatAckPacket(offset));
        }
    }

    private static void chat(Random random) throws Exception {
        String text = text(random, 256);
        Instant now = now(random);
        long salt = random.nextLong();
        file.println("chat " + now.toEpochMilli() + " " + salt + " " + GSON.toJson(text));
        LastSeenMessagesTracker.Update update = lastSeen.generateAndApplyUpdate();
        MessageSignature signature = encoder.pack(new SignedMessageBody(text, now, salt, update.lastSeen()));
        send(chatPacket(text, now, salt, signature, update.update()));
    }

    /** Up to 26.2 a signature may be null, from 26.3 on it is optional. */
    private static Packet<?> chatPacket(String text, Instant now, long salt, MessageSignature signature, LastSeenMessages.Update update) throws Exception {
        for (var constructor : ServerboundChatPacket.class.getConstructors()) {
            Class<?>[] takes = constructor.getParameterTypes();
            if (takes.length == 5) {
                Object given = takes[3] == Optional.class ? Optional.ofNullable(signature) : signature;
                return (Packet<?>) constructor.newInstance(text, now, salt, given, update);
            }
        }
        throw new IllegalStateException("no chat packet");
    }

    private static void command(Random random) {
        Instant now = now(random);
        long salt = random.nextLong();
        List<String[]> arguments = new ArrayList<>();
        for (int i = random.nextInt(4); i > 0; i--) {
            arguments.add(new String[] {"message" + (i == 1 ? "" : i), text(random, 100)});
        }
        String command = "msg someone " + text(random, 100);
        file.println("command " + now.toEpochMilli() + " " + salt + " " + GSON.toJson("/" + command) + " " + GSON.toJson(arguments));
        if (arguments.isEmpty()) {
            send(new ServerboundChatCommandPacket(command));
            return;
        }
        LastSeenMessagesTracker.Update update = lastSeen.generateAndApplyUpdate();
        List<ArgumentSignatures.Entry> signatures = new ArrayList<>();
        for (String[] argument : arguments) {
            MessageSignature signature = encoder.pack(new SignedMessageBody(argument[1], now, salt, update.lastSeen()));
            if (signature != null) {
                signatures.add(new ArgumentSignatures.Entry(argument[0], signature));
            }
        }
        send(new ServerboundChatCommandSignedPacket(command, now, salt, new ArgumentSignatures(signatures), update.update()));
    }

    private static Instant now(Random random) {
        return Instant.ofEpochMilli(1_700_000_000_000L + (random.nextLong() & 0xF_FFFF_FFFFL));
    }

    private static String text(Random random, int most) {
        StringBuilder text = new StringBuilder();
        for (int i = random.nextInt(random.nextInt(10) == 0 ? 60 : 6); i >= 0; i--) {
            String word = WORDS[random.nextInt(WORDS.length)];
            if (text.length() + word.length() <= most) {
                text.append(word);
            }
        }
        return text.toString();
    }

    private static MessageSignature signature(int number) {
        ByteBuffer bytes = ByteBuffer.allocate(256);
        while (bytes.hasRemaining()) {
            bytes.putInt(number);
        }
        return new MessageSignature(bytes.array());
    }

    @SuppressWarnings({"unchecked", "rawtypes"})
    private static void send(Packet<?> packet) {
        var buf = Unpooled.buffer();
        ((ProtocolInfo) protocol).codec().encode(buf, packet);
        file.println("sent " + ByteBufUtil.hexDump(buf));
        packets++;
    }

    private static String hex(byte[] bytes) {
        return ByteBufUtil.hexDump(bytes);
    }
}
