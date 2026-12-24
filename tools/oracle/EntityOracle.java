import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import net.minecraft.core.Holder;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.world.entity.EntityDimensions;
import net.minecraft.world.entity.EntityType;
import net.minecraft.world.entity.LivingEntity;
import net.minecraft.world.entity.ai.attributes.Attribute;
import net.minecraft.world.entity.ai.attributes.AttributeSupplier;
import net.minecraft.world.entity.ai.attributes.Attributes;
import net.minecraft.world.entity.ai.attributes.DefaultAttributes;

/**
 * Таблица видов сущностей для сервера (`derived/entities.txt`): коробка, категория появления,
 * дальность слежения и, у живых, начальные атрибуты.
 */
final class EntityOracle {
   private EntityOracle() {
   }

   @SuppressWarnings("unchecked")
   static void dump(Path file) throws IOException {
      StringBuilder out = new StringBuilder();
      for (EntityType<?> type : BuiltInRegistries.ENTITY_TYPE) {
         EntityDimensions size = type.getDimensions();
         out.append(BuiltInRegistries.ENTITY_TYPE.getKey(type))
               .append(' ').append(type.getCategory().getName())
               .append(' ').append(size.width())
               .append(' ').append(size.height())
               .append(' ').append(size.eyeHeight())
               .append(' ').append(type.clientTrackingRange())
               .append(' ').append(type.updateInterval())
               .append(' ').append(type.fireImmune() ? 1 : 0)
               .append(' ').append(type.getDefaultLootTable().map(k -> k.identifier().toString()).orElse("-"));
         if (DefaultAttributes.hasSupplier(type)) {
            AttributeSupplier supplier = DefaultAttributes.getSupplier((EntityType<? extends LivingEntity>) type);
            attribute(out, supplier, "health", Attributes.MAX_HEALTH);
            attribute(out, supplier, "speed", Attributes.MOVEMENT_SPEED);
            attribute(out, supplier, "damage", Attributes.ATTACK_DAMAGE);
            attribute(out, supplier, "follow", Attributes.FOLLOW_RANGE);
            attribute(out, supplier, "armor", Attributes.ARMOR);
            attribute(out, supplier, "toughness", Attributes.ARMOR_TOUGHNESS);
            attribute(out, supplier, "sturdy", Attributes.KNOCKBACK_RESISTANCE);
            attribute(out, supplier, "step", Attributes.STEP_HEIGHT);
         }
         out.append('\n');
      }
      for (String[] field : new String[][] {{"monster.Creeper", "DATA_SWELL_DIR"}, {"animal.sheep.Sheep", "DATA_WOOL_ID"}}) {
         try {
            var found = Class.forName("net.minecraft.world.entity." + field[0]).getDeclaredField(field[1]);
            found.setAccessible(true);
            System.out.println(field[1] + " " + ((net.minecraft.network.syncher.EntityDataAccessor<?>) found.get(null)).id());
         } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
         }
      }
      Files.writeString(file, out.toString());
   }

   private static void attribute(StringBuilder out, AttributeSupplier supplier, String name, Holder<Attribute> attribute) {
      if (supplier.hasAttribute(attribute)) {
         out.append(' ').append(name).append('=').append(supplier.getValue(attribute));
      }
   }
}
