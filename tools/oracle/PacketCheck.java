import io.netty.buffer.ByteBuf;
import io.netty.buffer.Unpooled;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.HexFormat;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Holder;
import net.minecraft.core.Registry;
import net.minecraft.core.RegistryAccess;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.network.protocol.Packet;
import net.minecraft.network.protocol.common.ClientboundUpdateTagsPacket;
import net.minecraft.network.protocol.configuration.ClientboundRegistryDataPacket;
import net.minecraft.network.protocol.configuration.ConfigurationProtocols;
import net.minecraft.network.protocol.game.ClientboundAddEntityPacket;
import net.minecraft.network.protocol.game.ClientboundSetEntityDataPacket;
import net.minecraft.network.syncher.EntityDataAccessor;
import net.minecraft.world.entity.Avatar;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.EntityTypes;
import net.minecraft.network.protocol.game.ClientboundLevelChunkWithLightPacket;
import net.minecraft.network.protocol.game.ClientboundLoginPacket;
import net.minecraft.network.protocol.game.ClientboundRespawnPacket;
import net.minecraft.network.protocol.game.CommonPlayerSpawnInfo;
import net.minecraft.network.protocol.game.ClientboundSetTimePacket;
import net.minecraft.network.protocol.game.GameProtocols;
import net.minecraft.network.protocol.login.LoginProtocols;
import net.minecraft.network.protocol.status.StatusProtocols;
import net.minecraft.resources.RegistryDataLoader;
import net.minecraft.resources.ResourceKey;
import net.minecraft.tags.TagKey;
import net.minecraft.util.SimpleBitStorage;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.biome.BiomeSource;
import net.minecraft.world.level.biome.Climate;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.chunk.LevelChunkSection;
import net.minecraft.world.level.chunk.PalettedContainerFactory;
import net.minecraft.world.level.levelgen.Heightmap;

/**
 * Читает пакеты, которые прислал сервер (строки `протокол hex`), кодеками клиента ванили. Пакет обязан
 * разобраться целиком, а реестры, теги и чанки совпасть с тем, что видит сама ваниль. Биомы чанков
 * сверяются с источником биомов ванили для зерна из `PACKET_SEED`. Измерение чанка берется из
 * пакета входа или смены мира того же соединения: его пакеты идут в файле подряд.
 */
final class PacketCheck {
   /** Высота мира и климат измерения. */
   private record Terrain(int minY, int height, BiomeSource source, Climate.Sampler sampler) {
      static Terrain of(long seed, String dim) {
         var world = StructureOracle.setup(seed, dim);
         boolean overworld = dim.equals("overworld");
         return new Terrain(overworld ? -64 : 0, overworld ? 384 : 256, world.generator().getBiomeSource(), world.rs().sampler());
      }
   }

   /** Каталог измерения из пакета входа или смены мира; тип измерения должен быть тем же. */
   private static String dimensionOf(CommonPlayerSpawnInfo spawn) {
      String type = spawn.dimensionType().unwrapKey().orElseThrow().identifier().getPath();
      check(type.equals(spawn.dimension().identifier().getPath()), "тип измерения " + type + " для " + spawn.dimension());
      return spawn.dimension() == Level.NETHER ? "nether" : spawn.dimension() == Level.END ? "the_end" : "overworld";
   }

   static void run(Path file) throws IOException {
      RegistryAccess.Frozen access = StructureOracle.registries();
      var factory = PalettedContainerFactory.create(access);
      var play = GameProtocols.CLIENTBOUND_TEMPLATE.bind(RegistryFriendlyByteBuf.decorator(access));
      long seed = Long.parseLong(System.getenv().getOrDefault("PACKET_SEED", "12345"));
      Map<String, Terrain> terrains = new java.util.HashMap<>();
      String dimension = "overworld";
      Map<String, Integer> seen = new TreeMap<>();
      List<String> registries = new ArrayList<>();
      int line = 0;
      // номера падающих блоков, предметов и динамита: у них свои поля данных
      java.util.Set<Integer> falling = new java.util.HashSet<>();
      java.util.Set<Integer> items = new java.util.HashSet<>();
      java.util.Set<Integer> primed = new java.util.HashSet<>();
      java.util.Set<Integer> orbs = new java.util.HashSet<>();
      // существа по номерам: у видов свои поля данных
      Map<Integer, net.minecraft.world.entity.EntityType<?>> mobs = new java.util.HashMap<>();
      // снаряды по номерам
      Map<Integer, net.minecraft.world.entity.EntityType<?>> shots = new java.util.HashMap<>();
      Map<Integer, net.minecraft.world.entity.EntityType<?>> decors = new java.util.HashMap<>();
      java.util.Set<Integer> boats = new java.util.HashSet<>();
      java.util.Map<Integer, net.minecraft.world.entity.EntityType<?>> carts = new java.util.HashMap<>();
      java.util.Set<Integer> clouds = new java.util.HashSet<>();
      java.util.Set<Integer> eyes = new java.util.HashSet<>();
      for (String text : Files.readAllLines(file)) {
         line++;
         String[] parts = text.split(" ");
         ByteBuf buf = Unpooled.wrappedBuffer(HexFormat.of().parseHex(parts[1]));
         Packet<?> packet;
         try {
            packet = switch (parts[0]) {
               case "status" -> StatusProtocols.CLIENTBOUND.codec().decode(buf);
               case "login" -> LoginProtocols.CLIENTBOUND.codec().decode(buf);
               case "configuration" -> ConfigurationProtocols.CLIENTBOUND.codec().decode(buf);
               case "play" -> play.codec().decode(buf);
               default -> throw new IllegalStateException("неизвестный протокол " + parts[0]);
            };
            check(buf.readableBytes() == 0, "остались лишние байты: " + buf.readableBytes());
            if (packet instanceof ClientboundRegistryDataPacket data) {
               checkRegistry(access, data);
               registries.add(data.registry().identifier().toString());
            } else if (packet instanceof ClientboundUpdateTagsPacket tags) {
               checkTags(access, tags);
            } else if (packet instanceof ClientboundLoginPacket login) {
               // вошедший возвращается в измерение, из которого вышел
               dimension = dimensionOf(login.commonPlayerSpawnInfo());
               // у нового соединения свои номера сущностей: в дампе лежат разные серверы
               List.of(falling, items, primed, orbs).forEach(java.util.Set::clear);
               mobs.clear();
               shots.clear();
               decors.clear();
               boats.clear();
               carts.clear();
               clouds.clear();
               eyes.clear();
            } else if (packet instanceof ClientboundRespawnPacket respawn) {
               dimension = dimensionOf(respawn.commonPlayerSpawnInfo());
               List.of(falling, items, primed, orbs).forEach(java.util.Set::clear);
               mobs.clear();
               shots.clear();
               decors.clear();
               boats.clear();
               carts.clear();
               clouds.clear();
               eyes.clear();
            } else if (packet instanceof ClientboundAddEntityPacket add) {
               var type = add.getType();
               // у стойки свои поля, хоть она и живая
               boolean mob = type != EntityTypes.PLAYER && type != EntityTypes.ARMOR_STAND
                     && net.minecraft.world.entity.ai.attributes.DefaultAttributes.hasSupplier(type);
               check(mob || type == EntityTypes.PLAYER || type == EntityTypes.FALLING_BLOCK || type == EntityTypes.ITEM
                     || type == EntityTypes.TNT || type == EntityTypes.EXPERIENCE_ORB || type == EntityTypes.LIGHTNING_BOLT
                     || type == EntityTypes.AREA_EFFECT_CLOUD || type == EntityTypes.LEASH_KNOT || type == EntityTypes.EYE_OF_ENDER
                     || type == EntityTypes.EVOKER_FANGS
                     || shot(type) || decor(type) || boat(type) || cart(type), "тип сущности " + type);
               if (type == EntityTypes.EYE_OF_ENDER) eyes.add(add.getId());
               else eyes.remove(add.getId());
               if (type == EntityTypes.AREA_EFFECT_CLOUD) clouds.add(add.getId());
               else clouds.remove(add.getId());
               if (cart(type)) carts.put(add.getId(), type);
               else carts.remove(add.getId());
               if (boat(type)) boats.add(add.getId());
               else boats.remove(add.getId());
               if (decor(type)) decors.put(add.getId(), type);
               else decors.remove(add.getId());
               if (shot(type)) shots.put(add.getId(), type);
               else shots.remove(add.getId());
               if (mob) mobs.put(add.getId(), type);
               else mobs.remove(add.getId());
               if (type == EntityTypes.EXPERIENCE_ORB) orbs.add(add.getId());
               else orbs.remove(add.getId());
               if (type == EntityTypes.TNT) primed.add(add.getId());
               else primed.remove(add.getId());
               if (type == EntityTypes.FALLING_BLOCK) falling.add(add.getId());
               else falling.remove(add.getId());
               if (type == EntityTypes.ITEM) items.add(add.getId());
               else items.remove(add.getId());
            } else if (packet instanceof ClientboundSetEntityDataPacket data && !falling.contains(data.id())) {
               if (items.contains(data.id())) checkData(data, "предмета", List.of(accessor(net.minecraft.world.entity.item.ItemEntity.class, "DATA_ITEM")));
               else if (primed.contains(data.id())) checkData(data, "динамита", List.of(accessor(net.minecraft.world.entity.item.PrimedTnt.class, "DATA_FUSE_ID")));
               else if (orbs.contains(data.id())) checkData(data, "сферы опыта", List.of(accessor(net.minecraft.world.entity.ExperienceOrb.class, "DATA_VALUE")));
               else if (mobs.containsKey(data.id())) checkMobData(data, mobs.get(data.id()));
               else if (shots.containsKey(data.id())) checkShotData(data, shots.get(data.id()));
               else if (decors.containsKey(data.id())) checkDecorData(data, decors.get(data.id()));
               else if (boats.contains(data.id())) checkBoatData(data);
               else if (carts.containsKey(data.id())) checkCartData(data, carts.get(data.id()));
               else if (clouds.contains(data.id())) checkCloudData(data);
               else if (eyes.contains(data.id())) checkData(data, "ока Края", List.of(accessor(net.minecraft.world.entity.projectile.EyeOfEnder.class, "DATA_ITEM_STACK")));
               else checkPlayerData(data);
            } else if (packet instanceof ClientboundSetTimePacket time) {
               for (var clock : time.clockUpdates().keySet()) {
                  String name = clock.unwrapKey().orElseThrow().identifier().getPath();
                  check(name.equals("overworld") || name.equals("the_end"), "часы " + clock);
               }
            } else if (packet instanceof ClientboundLevelChunkWithLightPacket chunk) {
               checkChunk(factory, chunk, terrains.computeIfAbsent(dimension, d -> Terrain.of(seed, d)));
               seen.merge("чанки с проверенными секциями: " + dimension, 1, Integer::sum);
            }
         } catch (RuntimeException e) {
            throw new IllegalStateException("строка " + line + " (" + parts[0] + "): " + e.getMessage(), e);
         }
         seen.merge(parts[0] + " " + packet.getClass().getSimpleName(), 1, Integer::sum);
      }
      if (!registries.isEmpty()) {
         List<String> expected = RegistryDataLoader.SYNCHRONIZED_REGISTRIES.stream().map(r -> r.key().identifier().toString()).toList();
         check(registries.subList(0, expected.size()).equals(expected), "порядок реестров " + registries);
      }
      seen.forEach((name, count) -> System.out.println(count + " " + name));
      System.out.println("пакеты разобраны кодеками ванили: " + line);
   }

   private static void check(boolean ok, String what) {
      if (!ok) throw new IllegalStateException(what);
   }

   /** Номера записей обязаны совпадать с номерами ванили: клиент знает записи по своему набору. */
   @SuppressWarnings("unchecked")
   private static void checkRegistry(RegistryAccess access, ClientboundRegistryDataPacket data) {
      Registry<Object> registry = (Registry<Object>) access.lookupOrThrow((ResourceKey<? extends Registry<Object>>) (ResourceKey<?>) data.registry());
      check(registry.size() == data.entries().size(), data.registry() + ": записей " + data.entries().size() + ", у ванили " + registry.size());
      for (int i = 0; i < data.entries().size(); i++) {
         var entry = data.entries().get(i);
         var vanilla = registry.getKey(registry.byId(i));
         check(entry.id().equals(vanilla), data.registry() + " номер " + i + ": " + entry.id() + ", у ванили " + vanilla);
         check(entry.data().isEmpty(), "данные записи не ожидались");
      }
   }

   @SuppressWarnings("unchecked")
   private static void checkTags(RegistryAccess access, ClientboundUpdateTagsPacket packet) {
      for (var e : packet.getTags().entrySet()) {
         Registry<Object> registry = (Registry<Object>) access.lookupOrThrow((ResourceKey<? extends Registry<Object>>) (ResourceKey<?>) e.getKey());
         var sent = e.getValue().resolve(registry).tags();
         long vanillaCount = registry.getTags().count();
         check(sent.size() == vanillaCount, e.getKey() + ": тегов " + sent.size() + ", у ванили " + vanillaCount);
         for (Map.Entry<TagKey<Object>, List<Holder<Object>>> tag : sent.entrySet()) {
            var vanilla = registry.get(tag.getKey()).orElseThrow(() -> new IllegalStateException("у ванили нет тега " + tag.getKey())).stream().map(h -> registry.getId(h.value())).toList();
            var ours = tag.getValue().stream().map(h -> registry.getId(h.value())).toList();
            check(ours.equals(vanilla), tag.getKey() + ": " + ours + ", у ванили " + vanilla);
         }
      }
   }

   private static void checkChunk(PalettedContainerFactory factory, ClientboundLevelChunkWithLightPacket packet, Terrain terrain) {
      var data = packet.getChunkData();
      var buf = data.getReadBuffer();
      var sections = new LevelChunkSection[terrain.height() / 16];
      int blockEntities = 0;
      List<Object> filled = fillBiomes(packet.getX(), packet.getZ(), terrain);
      for (int s = 0; s < sections.length; s++) {
         sections[s] = new LevelChunkSection(factory);
         sections[s].read(buf);
         int nonEmpty = count(sections[s], "nonEmptyBlockCount");
         int fluid = count(sections[s], "fluidCount");
         sections[s].recalcBlockCounts();
         check(nonEmpty == count(sections[s], "nonEmptyBlockCount"), "секция " + s + ": число блоков " + nonEmpty);
         check(fluid == count(sections[s], "fluidCount"), "секция " + s + ": число жидкостей " + fluid);
         for (int i = 0; i < 64; i++) {
            int qx = i & 3, qz = (i >> 2) & 3, qy = i >> 4;
            var expected = filled.get(s * 64 + qx * 16 + qy * 4 + qz);
            var sent = sections[s].getNoiseBiome(qx, qy, qz).unwrapKey();
            check(sent.equals(expected), "секция " + s + ", четверть " + qx + "," + qy + "," + qz + ": биом " + sent + ", у ванили " + expected);
         }
         for (int i = 0; i < 4096; i++) {
            if (sections[s].getBlockState(i & 15, i >> 8, (i >> 4) & 15).hasBlockEntity()) blockEntities++;
         }
      }
      check(buf.readableBytes() == 0, "лишние байты после секций");

      for (var map : data.getHeightmaps().entrySet()) {
         var heights = new SimpleBitStorage(9, 256, map.getValue());
         for (int x = 0; x < 16; x++) {
            for (int z = 0; z < 16; z++) {
               int top = 0;
               for (int y = terrain.height() - 1; y >= 0; y--) {
                  BlockState state = sections[y >> 4].getBlockState(x, y & 15, z);
                  if (map.getKey().isOpaque().test(state)) {
                     top = y + 1;
                     break;
                  }
               }
               check(heights.get(x + z * 16) == top, map.getKey() + " " + x + "," + z + ": " + heights.get(x + z * 16) + ", по блокам " + top);
            }
         }
      }
      check(data.getHeightmaps().keySet().stream().filter(Heightmap.Types::sendToClient).count() == 3, "карты высот " + data.getHeightmaps().keySet());

      int[] listed = {0};
      data.getBlockEntitiesTagsConsumer(packet.getX(), packet.getZ()).accept((pos, type, tag) -> {
         int y = pos.getY() - terrain.minY();
         BlockState state = sections[y >> 4].getBlockState(pos.getX() & 15, y & 15, pos.getZ() & 15);
         check(type.isValid(state), "блок-сущность не того типа в " + new BlockPos(pos) + ": " + state);
         listed[0]++;
      });
      check(listed[0] == blockEntities, "блок-сущностей " + listed[0] + ", блоков с ними " + blockEntities);

      var light = packet.getLightData();
      for (var layer : light.getSkyUpdates()) check(layer.length == 2048, "слой небесного света " + layer.length);
      for (var layer : light.getBlockUpdates()) check(layer.length == 2048, "слой света блоков " + layer.length);
   }

   /**
    * Биомы чанка так, как их заполняет стадия BIOMES на чистом потоке: секции снизу вверх, внутри
    * `x`, `y`, `z`. Поиск помнит прошлый результат, поэтому при ничьей важен порядок запросов.
    */
   private static List<Object> fillBiomes(int chunkX, int chunkZ, Terrain terrain) {
      List<Object> out = new ArrayList<>();
      Thread thread = new Thread(() -> {
         for (int s = 0; s < terrain.height() / 16; s++) {
            for (int i = 0; i < 64; i++) {
               int qx = chunkX * 4 + (i >> 4), qy = (terrain.minY() >> 2) + s * 4 + ((i >> 2) & 3), qz = chunkZ * 4 + (i & 3);
               out.add(terrain.source().getNoiseBiome(qx, qy, qz, terrain.sampler()).unwrapKey());
            }
         }
      });
      thread.start();
      try {
         thread.join();
      } catch (InterruptedException e) {
         throw new IllegalStateException(e);
      }
      return out;
   }

   private static int count(LevelChunkSection section, String field) {
      try {
         var f = LevelChunkSection.class.getDeclaredField(field);
         f.setAccessible(true);
         return f.getShort(section);
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
   }

   /** Номер и тип каждого поля данных обязаны совпасть с объявленными у игрока ванили. */
   private static void checkPlayerData(ClientboundSetEntityDataPacket packet) {
      checkData(packet, "игрока", List.of(
         accessor(Entity.class, "DATA_SHARED_FLAGS_ID"), accessor(Entity.class, "DATA_POSE"),
         accessor(Entity.class, "DATA_AIR_SUPPLY_ID"), accessor(net.minecraft.world.entity.LivingEntity.class, "DATA_LIVING_ENTITY_FLAGS"),
         accessor(net.minecraft.world.entity.LivingEntity.class, "DATA_HEALTH_ID"),
         accessor(net.minecraft.world.entity.LivingEntity.class, "SLEEPING_POS_ID"),
         accessor(net.minecraft.world.entity.LivingEntity.class, "DATA_EFFECT_PARTICLES"),
         accessor(net.minecraft.world.entity.LivingEntity.class, "DATA_EFFECT_AMBIENCE_ID"),
         accessor(net.minecraft.world.entity.player.Player.class, "DATA_PLAYER_ABSORPTION_ID"),
         accessor(Avatar.class, "DATA_PLAYER_MAIN_HAND"), accessor(Avatar.class, "DATA_PLAYER_MODE_CUSTOMISATION")));
   }

   /** Общие поля существа и свои у крипера и овцы. */
   private static void checkMobData(ClientboundSetEntityDataPacket packet, net.minecraft.world.entity.EntityType<?> type) {
      var known = new ArrayList<EntityDataAccessor<?>>(List.of(
         accessor(Entity.class, "DATA_SHARED_FLAGS_ID"), accessor(net.minecraft.world.entity.LivingEntity.class, "DATA_HEALTH_ID")));
      // имя с бирки
      known.add(accessor(Entity.class, "DATA_CUSTOM_NAME"));
      known.add(accessor(Entity.class, "DATA_CUSTOM_NAME_VISIBLE"));
      if (type == EntityTypes.CREEPER) {
         known.add(accessor(net.minecraft.world.entity.monster.Creeper.class, "DATA_SWELL_DIR"));
         known.add(accessor(net.minecraft.world.entity.monster.Creeper.class, "DATA_IS_POWERED"));
      }
      if (type == EntityTypes.SHEEP) known.add(accessor(net.minecraft.world.entity.animal.sheep.Sheep.class, "DATA_WOOL_ID"));
      if (type == EntityTypes.SLIME || type == EntityTypes.MAGMA_CUBE) {
         known.add(accessor(net.minecraft.world.entity.monster.cubemob.AbstractCubeMob.class, "ID_SIZE"));
      }
      if (type == EntityTypes.ENDERMAN) {
         var enderman = net.minecraft.world.entity.monster.EnderMan.class;
         known.add(accessor(enderman, "DATA_CARRY_STATE"));
         known.add(accessor(enderman, "DATA_CREEPY"));
         known.add(accessor(enderman, "DATA_STARED_AT"));
      }
      if (type == EntityTypes.WITCH) known.add(accessor(net.minecraft.world.entity.monster.Witch.class, "DATA_USING_ITEM"));
      if (type == EntityTypes.GHAST) known.add(accessor(net.minecraft.world.entity.monster.Ghast.class, "DATA_IS_CHARGING"));
      if (type == EntityTypes.BLAZE) known.add(accessor(net.minecraft.world.entity.monster.Blaze.class, "DATA_FLAGS_ID"));
      if (type == EntityTypes.IRON_GOLEM) known.add(accessor(net.minecraft.world.entity.animal.golem.IronGolem.class, "DATA_FLAGS_ID"));
      if (type == EntityTypes.SNOW_GOLEM) known.add(accessor(net.minecraft.world.entity.animal.golem.SnowGolem.class, "DATA_PUMPKIN_ID"));
      if (type == EntityTypes.WITHER) {
         var wither = net.minecraft.world.entity.boss.wither.WitherBoss.class;
         for (String field : List.of("DATA_TARGET_A", "DATA_TARGET_B", "DATA_TARGET_C", "DATA_ID_INV")) {
            known.add(accessor(wither, field));
         }
      }
      // хозяин, ошейник и злость у прирученных
      if (type == EntityTypes.WOLF || type == EntityTypes.CAT) {
         var tamable = net.minecraft.world.entity.TamableAnimal.class;
         known.add(accessor(tamable, "DATA_FLAGS_ID"));
         known.add(accessor(tamable, "DATA_OWNERUUID_ID"));
      }
      if (type == EntityTypes.WOLF) {
         var wolf = net.minecraft.world.entity.animal.wolf.Wolf.class;
         known.add(accessor(wolf, "DATA_COLLAR_COLOR"));
         known.add(accessor(wolf, "DATA_ANGER_END_TIME"));
         known.add(accessor(wolf, "DATA_VARIANT_ID"));
      }
      if (type == EntityTypes.CAT) {
         var cat = net.minecraft.world.entity.animal.feline.Cat.class;
         known.add(accessor(cat, "DATA_COLLAR_COLOR"));
         known.add(accessor(cat, "DATA_VARIANT_ID"));
      }
      if (type == EntityTypes.VILLAGER) {
         var villager = net.minecraft.world.entity.npc.villager.Villager.class;
         known.add(accessor(net.minecraft.world.entity.npc.villager.AbstractVillager.class, "DATA_UNHAPPY_COUNTER"));
         known.add(accessor(villager, "DATA_VILLAGER_DATA"));
      }
      // окрасы прочих животных
      if (type == EntityTypes.COW) known.add(accessor(net.minecraft.world.entity.animal.cow.Cow.class, "DATA_VARIANT_ID"));
      if (type == EntityTypes.PIG) known.add(accessor(net.minecraft.world.entity.animal.pig.Pig.class, "DATA_VARIANT_ID"));
      if (type == EntityTypes.CHICKEN) known.add(accessor(net.minecraft.world.entity.animal.chicken.Chicken.class, "DATA_VARIANT_ID"));
      if (type == EntityTypes.FROG) known.add(accessor(net.minecraft.world.entity.animal.frog.Frog.class, "DATA_VARIANT_ID"));
      // признак детеныша: детеныши пока только у этих
      if (type == EntityTypes.COW || type == EntityTypes.MOOSHROOM || type == EntityTypes.SHEEP
            || type == EntityTypes.PIG || type == EntityTypes.CHICKEN || type == EntityTypes.RABBIT
            || type == EntityTypes.WOLF || type == EntityTypes.CAT || type == EntityTypes.VILLAGER) {
         known.add(accessor(net.minecraft.world.entity.AgeableMob.class, "DATA_BABY_ID"));
      }
      known.add(accessor(net.minecraft.world.entity.Mob.class, "DATA_MOB_FLAGS_ID"));
      known.add(accessor(net.minecraft.world.entity.LivingEntity.class, "DATA_LIVING_ENTITY_FLAGS"));
      // поза и кровать у спящего жителя
      known.add(accessor(Entity.class, "DATA_POSE"));
      known.add(accessor(net.minecraft.world.entity.LivingEntity.class, "SLEEPING_POS_ID"));
      // свои поля прочих существ
      if (type == EntityTypes.BOGGED) known.add(accessor(net.minecraft.world.entity.monster.skeleton.Bogged.class, "DATA_SHEARED"));
      if (type == EntityTypes.PUFFERFISH) known.add(accessor(net.minecraft.world.entity.animal.fish.Pufferfish.class, "PUFF_STATE"));
      if (type == EntityTypes.SHULKER) known.add(accessor(net.minecraft.world.entity.monster.Shulker.class, "DATA_PEEK_ID"));
      if (type == EntityTypes.GUARDIAN || type == EntityTypes.ELDER_GUARDIAN) {
         known.add(accessor(net.minecraft.world.entity.monster.Guardian.class, "DATA_ID_ATTACK_TARGET"));
      }
      if (type == EntityTypes.ZOMBIE_VILLAGER) {
         var cured = net.minecraft.world.entity.monster.zombie.ZombieVillager.class;
         known.add(accessor(cured, "DATA_CONVERTING_ID"));
         known.add(accessor(cured, "DATA_VILLAGER_DATA"));
      }
      var zombie = net.minecraft.world.entity.monster.zombie.Zombie.class;
      if (type == EntityTypes.ZOMBIE || type == EntityTypes.HUSK) known.add(accessor(zombie, "DATA_DROWNED_CONVERSION_ID"));
      if (type == EntityTypes.ZOMBIE || type == EntityTypes.HUSK || type == EntityTypes.DROWNED
            || type == EntityTypes.ZOMBIE_VILLAGER || type == EntityTypes.ZOMBIFIED_PIGLIN) {
         known.add(accessor(zombie, "DATA_BABY_ID"));
      }
      if (type == EntityTypes.PIGLIN) known.add(accessor(net.minecraft.world.entity.monster.piglin.Piglin.class, "DATA_BABY_ID"));
      if (type == EntityTypes.HORSE || type == EntityTypes.DONKEY || type == EntityTypes.MULE || type == EntityTypes.LLAMA
            || type == EntityTypes.TRADER_LLAMA || type == EntityTypes.CAMEL || type == EntityTypes.SKELETON_HORSE
            || type == EntityTypes.ZOMBIE_HORSE) {
         known.add(accessor(net.minecraft.world.entity.animal.equine.AbstractHorse.class, "DATA_ID_FLAGS"));
         known.add(accessor(net.minecraft.world.entity.AgeableMob.class, "DATA_BABY_ID"));
      }
      if (type == EntityTypes.DONKEY || type == EntityTypes.MULE || type == EntityTypes.LLAMA
            || type == EntityTypes.TRADER_LLAMA) {
         known.add(accessor(net.minecraft.world.entity.animal.equine.AbstractChestedHorse.class, "DATA_ID_CHEST"));
      }
      if (type == EntityTypes.LLAMA || type == EntityTypes.TRADER_LLAMA) {
         known.add(accessor(net.minecraft.world.entity.animal.equine.Llama.class, "DATA_STRENGTH_ID"));
      }
      if (type == EntityTypes.PIG) known.add(accessor(net.minecraft.world.entity.animal.pig.Pig.class, "DATA_BOOST_TIME"));
      if (type == EntityTypes.STRIDER) known.add(accessor(net.minecraft.world.entity.monster.Strider.class, "DATA_BOOST_TIME"));
      if (type == EntityTypes.BEE) {
         known.add(accessor(net.minecraft.world.entity.animal.bee.Bee.class, "DATA_FLAGS_ID"));
         known.add(accessor(net.minecraft.world.entity.animal.bee.Bee.class, "DATA_ANGER_END_TIME"));
         known.add(accessor(net.minecraft.world.entity.AgeableMob.class, "DATA_BABY_ID"));
      }
      if (type == EntityTypes.HOGLIN || type == EntityTypes.STRIDER || type == EntityTypes.TURTLE || type == EntityTypes.GOAT
            || type == EntityTypes.ARMADILLO || type == EntityTypes.AXOLOTL || type == EntityTypes.DOLPHIN
            || type == EntityTypes.SQUID || type == EntityTypes.GLOW_SQUID) {
         known.add(accessor(net.minecraft.world.entity.AgeableMob.class, "DATA_BABY_ID"));
      }
      if (type == EntityTypes.ENDER_DRAGON) {
         known.add(accessor(net.minecraft.world.entity.boss.enderdragon.EnderDragon.class, "DATA_PHASE"));
      }
      checkData(packet, "существа " + type, known);
   }

   /** Типы сущностей появляются только после запуска реестров, поэтому не в поле класса. */
   private static boolean shot(net.minecraft.world.entity.EntityType<?> type) {
      return type == EntityTypes.ARROW || type == EntityTypes.SPECTRAL_ARROW || type == EntityTypes.SNOWBALL || type == EntityTypes.EGG
         || type == EntityTypes.ENDER_PEARL || type == EntityTypes.EXPERIENCE_BOTTLE || type == EntityTypes.SPLASH_POTION
         || type == EntityTypes.TRIDENT || type == EntityTypes.LINGERING_POTION || type == EntityTypes.DRAGON_FIREBALL
         || type == EntityTypes.FIREBALL || type == EntityTypes.SMALL_FIREBALL || type == EntityTypes.FISHING_BOBBER
         || type == EntityTypes.FIREWORK_ROCKET || type == EntityTypes.WIND_CHARGE || type == EntityTypes.WITHER_SKULL
         || type == EntityTypes.BREEZE_WIND_CHARGE || type == EntityTypes.SHULKER_BULLET;
   }

   /** Поля облака эффектов: радиус, ожидание и частица. */
   private static void checkCloudData(ClientboundSetEntityDataPacket packet) {
      var cloud = net.minecraft.world.entity.AreaEffectCloud.class;
      checkData(packet, "облака", List.of(accessor(cloud, "DATA_RADIUS"), accessor(cloud, "DATA_WAITING"),
            accessor(cloud, "DATA_PARTICLE")));
   }

   private static boolean boat(net.minecraft.world.entity.EntityType<?> type) {
      String name = net.minecraft.core.registries.BuiltInRegistries.ENTITY_TYPE.getKey(type).getPath();
      return name.endsWith("_boat") || name.endsWith("_raft");
   }

   /** Поля лодки: удар и весла. */
   private static void checkBoatData(ClientboundSetEntityDataPacket packet) {
      var vehicle = net.minecraft.world.entity.vehicle.VehicleEntity.class;
      var boat = net.minecraft.world.entity.vehicle.boat.AbstractBoat.class;
      checkData(packet, "лодки", List.of(accessor(vehicle, "DATA_ID_HURT"), accessor(vehicle, "DATA_ID_HURTDIR"),
            accessor(vehicle, "DATA_ID_DAMAGE"), accessor(boat, "DATA_ID_PADDLE_LEFT"), accessor(boat, "DATA_ID_PADDLE_RIGHT")));
   }

   private static boolean cart(net.minecraft.world.entity.EntityType<?> type) {
      return net.minecraft.core.registries.BuiltInRegistries.ENTITY_TYPE.getKey(type).getPath().endsWith("minecart");
   }

   /** Поля вагонетки: удар и топливо печи. */
   private static void checkCartData(ClientboundSetEntityDataPacket packet, net.minecraft.world.entity.EntityType<?> type) {
      var vehicle = net.minecraft.world.entity.vehicle.VehicleEntity.class;
      var known = new ArrayList<EntityDataAccessor<?>>(List.of(accessor(vehicle, "DATA_ID_HURT"),
            accessor(vehicle, "DATA_ID_HURTDIR"), accessor(vehicle, "DATA_ID_DAMAGE")));
      if (type == EntityTypes.FURNACE_MINECART) {
         known.add(accessor(net.minecraft.world.entity.vehicle.minecart.MinecartFurnace.class, "DATA_ID_FUEL"));
      }
      checkData(packet, "вагонетки " + type, known);
   }

   private static boolean decor(net.minecraft.world.entity.EntityType<?> type) {
      return type == EntityTypes.ITEM_FRAME || type == EntityTypes.GLOW_ITEM_FRAME || type == EntityTypes.PAINTING
         || type == EntityTypes.ARMOR_STAND || type == EntityTypes.END_CRYSTAL;
   }

   /** Поля рамки, картины, стойки для брони и кристалла Края. */
   private static void checkDecorData(ClientboundSetEntityDataPacket packet, net.minecraft.world.entity.EntityType<?> type) {
      var known = new ArrayList<EntityDataAccessor<?>>();
      known.add(accessor(Entity.class, "DATA_SHARED_FLAGS_ID"));
      if (type == EntityTypes.END_CRYSTAL) {
         var crystal = net.minecraft.world.entity.boss.enderdragon.EndCrystal.class;
         known.add(accessor(crystal, "DATA_BEAM_TARGET"));
         known.add(accessor(crystal, "DATA_SHOW_BOTTOM"));
      } else if (type == EntityTypes.ARMOR_STAND) {
         var stand = net.minecraft.world.entity.decoration.ArmorStand.class;
         for (String name : List.of("DATA_CLIENT_FLAGS", "DATA_HEAD_POSE", "DATA_BODY_POSE", "DATA_LEFT_ARM_POSE",
               "DATA_RIGHT_ARM_POSE", "DATA_LEFT_LEG_POSE", "DATA_RIGHT_LEG_POSE")) {
            known.add(accessor(stand, name));
         }
      } else {
         known.add(accessor(net.minecraft.world.entity.decoration.HangingEntity.class, "DATA_DIRECTION"));
         if (type == EntityTypes.PAINTING) {
            known.add(accessor(net.minecraft.world.entity.decoration.painting.Painting.class, "DATA_PAINTING_VARIANT_ID"));
         } else {
            known.add(accessor(net.minecraft.world.entity.decoration.ItemFrame.class, "DATA_ITEM"));
            known.add(accessor(net.minecraft.world.entity.decoration.ItemFrame.class, "DATA_ROTATION"));
         }
      }
      checkData(packet, "украшения " + type, known);
   }

   private static void checkShotData(ClientboundSetEntityDataPacket packet, net.minecraft.world.entity.EntityType<?> type) {
      var known = new ArrayList<EntityDataAccessor<?>>();
      if (type == EntityTypes.ARROW || type == EntityTypes.SPECTRAL_ARROW || type == EntityTypes.TRIDENT) {
         var arrow = net.minecraft.world.entity.projectile.arrow.AbstractArrow.class;
         known.add(accessor(arrow, "ID_FLAGS"));
         known.add(accessor(arrow, "PIERCE_LEVEL"));
         known.add(accessor(arrow, "IN_GROUND"));
         if (type == EntityTypes.ARROW) known.add(accessor(net.minecraft.world.entity.projectile.arrow.Arrow.class, "ID_EFFECT_COLOR"));
         if (type == EntityTypes.TRIDENT) {
            var trident = net.minecraft.world.entity.projectile.arrow.ThrownTrident.class;
            known.add(accessor(trident, "ID_LOYALTY"));
            known.add(accessor(trident, "ID_FOIL"));
         }
      } else if (type == EntityTypes.FISHING_BOBBER) {
         var hook = net.minecraft.world.entity.projectile.FishingHook.class;
         known.add(accessor(hook, "DATA_HOOKED_ENTITY"));
         known.add(accessor(hook, "DATA_BITING"));
      } else if (type == EntityTypes.FIREWORK_ROCKET) {
         var rocket = net.minecraft.world.entity.projectile.FireworkRocketEntity.class;
         known.add(accessor(rocket, "DATA_ID_FIREWORKS_ITEM"));
         known.add(accessor(rocket, "DATA_ATTACHED_TO_TARGET"));
         known.add(accessor(rocket, "DATA_SHOT_AT_ANGLE"));
      } else if (type == EntityTypes.WITHER_SKULL) {
         known.add(accessor(net.minecraft.world.entity.projectile.hurtingprojectile.WitherSkull.class, "DATA_DANGEROUS"));
      } else if (type != EntityTypes.DRAGON_FIREBALL) {
         known.add(accessor(net.minecraft.world.entity.projectile.throwableitemprojectile.ThrowableItemProjectile.class, "DATA_ITEM_STACK"));
      }
      checkData(packet, "снаряда " + type, known);
   }

   private static void checkData(ClientboundSetEntityDataPacket packet, String of, List<EntityDataAccessor<?>> known) {
      for (var value : packet.packedItems()) {
         check(known.stream().anyMatch(a -> a.id() == value.id() && a.serializer() == value.serializer()),
            "поле данных " + of + " " + value.id() + " = " + value.value());
      }
   }

   private static EntityDataAccessor<?> accessor(Class<?> owner, String name) {
      try {
         var field = owner.getDeclaredField(name);
         field.setAccessible(true);
         return (EntityDataAccessor<?>) field.get(null);
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
   }
}
