import java.io.PrintStream;
import java.lang.reflect.Method;
import java.util.Locale;

/**
 * Run with the unmodified 1.16.5 client and its libraries on the classpath.
 * Each TSV row is name, descriptor, arguments, result. Floats are raw IEEE 754 bits.
 */
public final class Combat116Reference {
    public static void main(String[] args) throws ReflectiveOperationException {
        // The game's class initializers may log. Keep stdout exclusively for the comparison.
        PrintStream rows = System.out;
        System.setOut(System.err);
        try {
            Class<?> combat = Class.forName("api");
            Method armor = combat.getMethod("a", float.class, float.class, float.class);
            Method magic = combat.getMethod("a", float.class, float.class);

            // Damage, armor points, toughness. Exercise both clamp boundaries and their interior.
            float[][] hits = {
                {0f, 0f, 0f}, {-0f, 20f, 8f}, {Float.MIN_VALUE, 1f, 0f},
                {1f, 0f, 0f}, {3.5f, 5f, 0f}, {7.25f, 15f, 2f},
                {10f, 20f, 0f}, {10f, 20f, 8f}, {10f, 20f, 12f},
                {15.999f, 10f, 0f}, {16f, 10f, 0f}, {16.001f, 10f, 0f},
                {2f, 30f, 8f}, {80f, 20f, 12f}, {Float.MAX_VALUE, 20f, 8f}
            };
            for (float[] hit : hits) {
                float result = (float) armor.invoke(null, hit[0], hit[1], hit[2]);
                rows.printf(Locale.ROOT, "a\t(FFF)F\t%08x\t%08x\t%08x\t%08x%n",
                        bits(hit[0]), bits(hit[1]), bits(hit[2]), bits(result));
            }

            for (float damage : new float[]{-0f, 0.5f, 7.25f, 20f, 100f}) {
                for (float protection : new float[]{-1f, 0f, 1f, 8.5f, 19.999f, 20f, 20.001f, 32f}) {
                    float result = (float) magic.invoke(null, damage, protection);
                    rows.printf(Locale.ROOT, "a\t(FF)F\t%08x\t%08x\t%08x%n",
                            bits(damage), bits(protection), bits(result));
                }
            }
        } finally {
            System.setOut(rows);
        }
    }

    private static int bits(float value) {
        return Float.floatToRawIntBits(value);
    }
}
