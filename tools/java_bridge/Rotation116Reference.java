import java.io.PrintStream;
import java.lang.reflect.Method;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.MessageDigest;
import java.util.HexFormat;
import java.util.Locale;
import java.util.Map;
import org.objectweb.asm.ClassReader;
import org.objectweb.asm.ClassWriter;
import org.objectweb.asm.commons.ClassRemapper;
import org.objectweb.asm.commons.Remapper;

/**
 * Isolated reference only. Use the stock 1.16.5 game and ASM on the classpath.
 * Link the unchanged controller's static rotation method to vanilla without
 * starting Forge. The Rust side resolves the names independently from MCPConfig.
 */
public final class Rotation116Reference extends ClassLoader {
    private static final String CONTROLLER =
        "io/github/chaosawakens/common/entity/ai/controllers/body/base/SmoothBodyController";
    private static final String SHA256 =
        "210a9a5a4a7d0f6eb6911e1405da82b9fac990cf176f4c658f53ae443de2fb73";

    private static class Names extends Remapper {
        Names() { super(org.objectweb.asm.Opcodes.ASM9); }

        private final Map<String, String> owners = Map.of(
            "net/minecraft/entity/ai/controller/BodyController", "auu",
            "net/minecraft/entity/MobEntity", "aqn",
            "net/minecraft/util/math/MathHelper", "afm");

        @Override public String map(String name) {
            return owners.getOrDefault(name, name);
        }

        @Override public String mapMethodName(String owner, String name, String desc) {
            if ("afm".equals(owners.get(owner)) && "func_203302_c".equals(name) && "(FF)F".equals(desc))
                return "c";
            return name;
        }
    }

    private Class<?> controller(Path path) throws Exception {
        if (Files.size(path) != 11309977) throw new IllegalArgumentException("Wrong mod length");
        byte[] bytes = Files.readAllBytes(path);
        if (!SHA256.equals(HexFormat.of().formatHex(MessageDigest.getInstance("SHA-256").digest(bytes))))
            throw new IllegalArgumentException("Wrong mod build");
        try (var input = new java.util.jar.JarInputStream(new java.io.ByteArrayInputStream(bytes))) {
            for (var entry = input.getNextJarEntry(); entry != null; entry = input.getNextJarEntry()) {
                if (!entry.getName().equals(CONTROLLER + ".class")) continue;
                ClassReader from = new ClassReader(input.readAllBytes());
                ClassWriter out = new ClassWriter(0);
                from.accept(new ClassRemapper(out, new Names()), 0);
                byte[] linked = out.toByteArray();
                return defineClass(CONTROLLER.replace('/', '.'), linked, 0, linked.length);
            }
        }
        throw new IllegalArgumentException("Controller not found");
    }

    public static void main(String[] args) throws Exception {
        PrintStream rows = System.out;
        System.setOut(System.err);
        try {
            var controller = new Rotation116Reference().controller(Path.of(args[0]));
            Method rotation = controller.getDeclaredMethod("approachRot", float.class, float.class, float.class);
            rotation.setAccessible(true);
            for (float[] angles : new float[][] {
                {0, 0}, {-0f, 0}, {1, -1}, {-1, 1}, {179, -179}, {-179, 179},
                {180, 0}, {-180, 0}, {270.75f, 91.25f}, {-400, 400}, {1440, 1080}, {5.7f, 5.1f}
            }) {
                for (float step : new float[] {0, 1, 10, 180}) {
                    float result = (float) rotation.invoke(null, angles[0], angles[1], step);
                    rows.printf(Locale.ROOT, "%08x\t%08x\t%08x\t%08x%n",
                        Float.floatToRawIntBits(angles[0]), Float.floatToRawIntBits(angles[1]),
                        Float.floatToRawIntBits(step), Float.floatToRawIntBits(result));
                }
            }
        } finally {
            System.setOut(rows);
        }
    }
}
