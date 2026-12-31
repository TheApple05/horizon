import java.lang.reflect.Method;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.MessageDigest;
import java.util.HexFormat;
import java.util.jar.JarInputStream;
import org.objectweb.asm.ClassReader;
import org.objectweb.asm.ClassVisitor;
import org.objectweb.asm.ClassWriter;
import org.objectweb.asm.MethodVisitor;
import org.objectweb.asm.Opcodes;

/** Offline reference for an isolated mixin. No game classes are defined or launched. */
public final class Seed116Reference extends ClassLoader {
    private static final String MIXIN = "io/github/chaosawakens/mixins/NoiseChunkGeneratorMixin";
    private static final String HASH =
        "210a9a5a4a7d0f6eb6911e1405da82b9fac990cf176f4c658f53ae443de2fb73";

    private Class<?> load(byte[] data) {
        // Keep the two original methods and the long field. Other descriptors require Forge.
        ClassWriter writer = new ClassWriter(0);
        ClassReader reader = new ClassReader(data);
        writer.visit(Opcodes.V1_8, Opcodes.ACC_PUBLIC, MIXIN, null, "java/lang/Object", null);
        writer.visitField(Opcodes.ACC_PRIVATE | Opcodes.ACC_STATIC, "generationSeed", "J", null, null).visitEnd();
        reader.accept(new ClassVisitor(Opcodes.ASM9) {
            @Override public MethodVisitor visitMethod(int access, String name, String desc,
                                                        String signature, String[] exceptions) {
                if ((name.equals("chaosawakens$init") && desc.equals("(J)J"))
                        || (name.equals("getGenerationSeed") && desc.equals("()J")))
                    return writer.visitMethod(access, name, desc, signature, exceptions);
                return null;
            }
        }, 0);
        writer.visitEnd();
        byte[] bytes = writer.toByteArray();
        return defineClass(null, bytes, 0, bytes.length);
    }

    private static byte[] mixin(Path path) throws Exception {
        if (Files.size(path) != 11309977) throw new IllegalArgumentException("Wrong mod length");
        byte[] bytes = Files.readAllBytes(path);
        if (!HASH.equals(HexFormat.of().formatHex(MessageDigest.getInstance("SHA-256").digest(bytes))))
            throw new IllegalArgumentException("Wrong mod build");
        try (var input = new JarInputStream(new java.io.ByteArrayInputStream(bytes))) {
            for (var entry = input.getNextJarEntry(); entry != null; entry = input.getNextJarEntry())
                if (entry.getName().equals(MIXIN + ".class")) return input.readAllBytes();
        }
        throw new IllegalArgumentException("Missing seed mixin");
    }

    public static void main(String[] args) throws Exception {
        byte[] bytes = mixin(Path.of(args[0]));
        for (int run = 0; run < 2; ++run) {
            var type = new Seed116Reference().load(bytes);
            Method change = type.getDeclaredMethod("chaosawakens$init", long.class);
            Method read = type.getDeclaredMethod("getGenerationSeed");
            change.setAccessible(true);
            read.setAccessible(true);
            for (long seed : new long[] {0, 441165, 0, -99, 0, Long.MAX_VALUE, 0, Long.MIN_VALUE,
                    0, 9007199254740993L, 0, 0, -1, 0}) {
                var before = read.invoke(null);
                var changed = change.invoke(null, seed);
                System.out.println(run + "\t" + seed + "\t" + before + "\t" + changed + "\t" + read.invoke(null));
            }
        }
    }
}
