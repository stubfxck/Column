import java.io.IOException;
import java.nio.file.Path;
import net.minecraft.core.RegistryAccess;
import net.minecraft.core.UUIDUtil;
import net.minecraft.nbt.CompoundTag;
import net.minecraft.nbt.ListTag;
import net.minecraft.nbt.NbtAccounter;
import net.minecraft.nbt.NbtIo;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.util.ProblemReporter;
import net.minecraft.world.ItemStackWithSlot;
import net.minecraft.world.entity.EntityEquipment;
import net.minecraft.world.entity.player.Abilities;
import net.minecraft.world.food.FoodData;
import net.minecraft.world.level.GameType;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.storage.TagValueInput;
import net.minecraft.world.level.storage.ValueInput;
import net.minecraft.world.phys.Vec2;
import net.minecraft.world.phys.Vec3;

/**
 * Читает файл игрока, записанный Column (`PLAYER`), теми же кодеками, что и ваниль. Ни одна запись
 * не должна отброситься: каждый предмет разбирается, у каждого поля ожидаемый тип.
 */
final class PlayerCheck {
   static void run(Path file) throws IOException {
      RegistryAccess.Frozen access = StructureOracle.registries();
      CompoundTag data = NbtIo.readCompressed(file, NbtAccounter.unlimitedHeap());
      var problems = new ProblemReporter.Collector();
      ValueInput input = TagValueInput.create(problems, access, data);

      require(input.read("Pos", Vec3.CODEC).isPresent(), "Pos");
      require(input.read("Motion", Vec3.CODEC).isPresent(), "Motion");
      require(input.read("Rotation", Vec2.CODEC).isPresent(), "Rotation");
      require(input.read("UUID", UUIDUtil.CODEC).isPresent(), "UUID");
      require(input.read("Dimension", Level.RESOURCE_KEY_CODEC).isPresent(), "Dimension");
      require(input.read("playerGameType", GameType.LEGACY_ID_CODEC).isPresent(), "playerGameType");
      require(input.read("abilities", Abilities.Packed.CODEC).isPresent(), "abilities");
      for (String name : new String[] {
         "DataVersion", "OnGround", "fall_distance", "Fire", "Air", "PortalCooldown", "Health", "foodLevel",
         "foodTickTimer", "foodSaturationLevel", "foodExhaustionLevel", "seenCredits", "SelectedItemSlot"
      }) {
         require(data.get(name) instanceof net.minecraft.nbt.NumericTag, name);
      }
      new FoodData().readAdditionalSaveData(input);
      require(data.get("SleepTimer") instanceof net.minecraft.nbt.NumericTag, "SleepTimer");
      var respawn = input.read("respawn", ServerPlayer.RespawnConfig.CODEC);
      require(respawn.isPresent() == data.contains("respawn"), "respawn");
      respawn.ifPresent(config -> System.out.println("точка возрождения " + config.respawnData()));

      int stacks = 0;
      for (String list : new String[] {"Inventory", "EnderItems"}) {
         int written = data.get(list) instanceof ListTag tags ? tags.size() : -1;
         int read = 0;
         for (ItemStackWithSlot entry : input.listOrEmpty(list, ItemStackWithSlot.CODEC)) {
            require(!entry.stack().isEmpty(), list + ": пустая стопка");
            System.out.println(list + " " + entry.slot() + " " + entry.stack() + " " + entry.stack().getComponentsPatch());
            read++;
         }
         require(read == written, list + ": прочитано " + read + " из " + written);
         stacks += read;
      }
      var equipment = input.read("equipment", EntityEquipment.CODEC);
      require(equipment.isPresent() == data.contains("equipment"), "equipment");
      require(problems.isEmpty(), problems.getReport());
      System.out.println("данные игрока прочитаны ванилью: стопок " + stacks + ", снаряжение " + data.get("equipment"));
   }

   private static void require(boolean ok, String what) {
      if (!ok) throw new IllegalStateException(what);
   }
}
