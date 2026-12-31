import java.nio.file.Path;
import java.security.MessageDigest;
import java.util.HexFormat;
import java.util.Locale;
import java.util.jar.JarFile;
import org.objectweb.asm.ClassReader;
import org.objectweb.asm.ClassWriter;
import org.objectweb.asm.Opcodes;
import org.objectweb.asm.commons.ClassRemapper;
import org.objectweb.asm.commons.Remapper;

/**
 * Reference for KeyboardInput.tick. Only the key source is substituted so
 * this can run without an OpenGL context, window, or saved game preferences.
 */
public final class Keyboard116Reference extends ClassLoader {
    Keyboard116Reference() { super(Keyboard116Reference.class.getClassLoader()); }
    public static final class Key {
        boolean down;
        public boolean d() { return down; }
    }
    public static final class Settings {
        public final Key af = new Key(), ah = new Key(), ag = new Key(), ai = new Key();
        public final Key aj = new Key(), ak = new Key();
    }

    private Class<?> keyboard(Path jar) throws Exception {
        var digest = MessageDigest.getInstance("SHA-256");
        try (var in = java.nio.file.Files.newInputStream(jar);
             var stream = new java.security.DigestInputStream(in, digest)) {
            stream.transferTo(java.io.OutputStream.nullOutputStream());
        }
        if (!HexFormat.of().formatHex(digest.digest()).equals(
            "00b5ebbc33e95ea88c1ab80601599c9827e9aa861d93ccc2cfcbbfd996e86263"))
            throw new IllegalArgumentException("Wrong client");
        try (var file = new JarFile(jar.toFile())) {
            ClassReader from = new ClassReader(file.getInputStream(file.getJarEntry("dzl.class")));
            ClassWriter out = new ClassWriter(0);
            from.accept(new ClassRemapper(out, new Remapper(Opcodes.ASM9) {
                @Override public String map(String name) {
                    return switch (name) {
                        case "dzl" -> "IsolatedKeyboard";
                        case "dkd" -> "Keyboard116Reference$Settings";
                        case "djw" -> "Keyboard116Reference$Key";
                        default -> name;
                    };
                }
            }), 0);
            byte[] linked = out.toByteArray();
            return defineClass("IsolatedKeyboard", linked, 0, linked.length);
        }
    }

    public static void main(String[] args) throws Exception {
        var settings = new Settings();
        var type = new Keyboard116Reference().keyboard(Path.of(args[0]));
        var input = type.getConstructor(Settings.class).newInstance(settings);
        var tick = type.getMethod("a", boolean.class);
        var left = type.getField("a");
        var forward = type.getField("b");
        for (int mask = 0; mask < 32; ++mask) {
            settings.af.down = (mask & 1) != 0;
            settings.ah.down = (mask & 2) != 0;
            settings.ag.down = (mask & 4) != 0;
            settings.ai.down = (mask & 8) != 0;
            tick.invoke(input, (mask & 16) != 0);
            System.out.printf(Locale.ROOT, "%d\t%08x\t%08x%n", mask,
                Float.floatToRawIntBits(left.getFloat(input)), Float.floatToRawIntBits(forward.getFloat(input)));
        }
    }
}
