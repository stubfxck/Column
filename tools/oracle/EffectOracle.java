import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Random;
import net.minecraft.core.Holder;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.resources.Identifier;
import net.minecraft.world.effect.MobEffect;
import net.minecraft.world.effect.MobEffectInstance;

/**
 * Повторное наложение и тик эффекта (`MobEffectInstance`). Строки: `case имя`, затем
 * `add усиление длительность фон частицы значок изменилось : состояние` и
 * `tick сколько когда_действовал : состояние`. Состояние это эффект и все спрятанные за ним.
 */
final class EffectOracle {
   private static final String[] EFFECTS = {
         "speed", "strength", "regeneration", "poison", "wither", "hunger", "saturation", "instant_health",
         "instant_damage", "absorption"};
   private static final int[] AMPLIFIERS = {0, 0, 0, 1, 1, 2, 3, 4, 5, 6, 31, 32, 33, 255};
   private static final int[] DURATIONS = {-1, 1, 2, 3, 5, 10, 24, 25, 26, 49, 50, 51, 80, 120, 600};

   static void run(Path file, int cases) throws IOException {
      net.minecraft.SharedConstants.tryDetectVersion();
      net.minecraft.server.Bootstrap.bootStrap();
      Random random = new Random(20261224L);
      StringBuilder out = new StringBuilder();
      for (int i = 0; i < cases; i++) {
         String name = "minecraft:" + EFFECTS[random.nextInt(EFFECTS.length)];
         Holder<MobEffect> effect = BuiltInRegistries.MOB_EFFECT.get(Identifier.parse(name)).orElseThrow();
         out.append("case ").append(name).append('\n');
         MobEffectInstance held = null;
         int age = 0;
         int steps = 3 + random.nextInt(10);
         for (int step = 0; step < steps; step++) {
            if (held == null || random.nextInt(2) == 0) {
               int amplifier = AMPLIFIERS[random.nextInt(AMPLIFIERS.length)];
               int duration = DURATIONS[random.nextInt(DURATIONS.length)];
               boolean ambient = random.nextInt(4) == 0;
               boolean visible = random.nextInt(4) != 0;
               boolean icon = random.nextInt(4) != 0;
               MobEffectInstance added = new MobEffectInstance(effect, duration, amplifier, ambient, visible, icon);
               boolean changed = true;
               if (held == null) {
                  held = added;
               } else {
                  changed = held.update(added);
               }
               out.append("add ").append(amplifier).append(' ').append(duration).append(' ').append(bit(ambient)).append(' ')
                     .append(bit(visible)).append(' ').append(bit(icon)).append(' ').append(bit(changed));
            } else {
               int ticks = 1 + random.nextInt(60);
               StringBuilder dues = new StringBuilder();
               for (int tick = 0; tick < ticks && held != null; tick++) {
                  int count = held.isInfiniteDuration() ? age : held.getDuration();
                  dues.append(bit(effect.value().shouldApplyEffectTickThisTick(count, held.getAmplifier())));
                  held.tickClient();
                  age++;
                  if (!held.isInfiniteDuration() && held.getDuration() <= 0) {
                     held = null;
                  }
               }
               out.append("tick ").append(ticks).append(' ').append(dues);
            }
            out.append(" :");
            for (MobEffectInstance at = held; at != null; at = hidden(at)) {
               out.append(' ').append(at.getAmplifier()).append(',').append(at.getDuration()).append(',')
                     .append(bit(at.isAmbient())).append(',').append(bit(at.isVisible())).append(',').append(bit(at.showIcon()));
            }
            out.append('\n');
         }
      }
      Files.writeString(file, out.toString());
   }

   private static int bit(boolean value) {
      return value ? 1 : 0;
   }

   private static MobEffectInstance hidden(MobEffectInstance of) {
      try {
         var field = MobEffectInstance.class.getDeclaredField("hiddenEffect");
         field.setAccessible(true);
         return (MobEffectInstance) field.get(of);
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
   }
}
