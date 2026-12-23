import java.io.IOException;
import java.lang.reflect.Field;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.sounds.SoundEvent;
import net.minecraft.sounds.SoundSource;
import net.minecraft.util.RandomSource;
import net.minecraft.world.InteractionHand;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.item.BlockItem;
import net.minecraft.world.item.Item;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.item.context.BlockPlaceContext;
import net.minecraft.world.level.ChunkPos;
import net.minecraft.world.level.GameType;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.entity.BlockEntity;
import net.minecraft.world.level.block.entity.SignBlockEntity;
import net.minecraft.world.level.block.state.BlockBehaviour;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.border.WorldBorder;
import net.minecraft.world.level.material.Fluid;
import net.minecraft.world.level.material.FluidState;
import net.minecraft.world.level.redstone.NeighborUpdater;
import net.minecraft.world.phys.BlockHitResult;
import net.minecraft.world.phys.Vec3;
import net.minecraft.world.phys.shapes.CollisionContext;
import net.minecraft.world.ticks.LevelChunkTicks;
import net.minecraft.world.ticks.LevelTicks;
import net.minecraft.world.ticks.ScheduledTick;
import net.minecraft.world.level.block.LiquidBlock;
import net.minecraft.world.level.block.SpongeBlock;

/**
 * Эталон правой кнопки: настоящий {@code BlockItem.place} ванили на подменном мире из случайной
 * окрестности. Строки `случай предмет x y z грань hx hy hz yaw pitch присед | x y z состояние ... |
 * x y z блок задержка ...`: изменения и поставленные тики в порядке постановки; окрестность обе
 * стороны строят по номеру случая одним генератором. В режиме тиков вместо щелчка тикает один блок
 * окрестности, строка начинается с `случай x y z`. Случайные тики идут отдельным режимом
 * ({@link #runRandom}).
 */
final class ClickOracle {
   static final int Y = 64;
   static final int RADIUS = 2;

   /** Блоки окрестности; порядок и состав повторены в заголовке эталона. */
   static final String[] PALETTE = {
      "stone", "dirt", "grass_block", "sand", "farmland", "soul_sand", "glass", "water", "oak_planks",
      "oak_log", "jungle_log", "oak_slab", "smooth_stone_slab", "oak_stairs", "cobblestone_stairs",
      "oak_fence", "nether_brick_fence", "cobblestone_wall", "glass_pane", "iron_bars", "oak_fence_gate",
      "oak_door", "iron_door", "oak_trapdoor", "torch", "wall_torch", "chest", "furnace", "snow",
      "short_grass", "tall_grass", "poppy", "oak_sapling", "oak_leaves", "ladder", "vine",
      "glow_lichen", "candle", "lantern", "iron_chain", "end_rod", "lever", "stone_button", "glowstone",
      "pumpkin", "mycelium", "podzol", "hopper", "anvil", "red_bed", "campfire", "cactus",
      "sugar_cane", "bamboo", "kelp", "seagrass", "sea_pickle", "big_dripleaf", "white_carpet",
      "moss_carpet", "hay_block", "bell", "cake", "flower_pot", "sweet_berry_bush", "wheat",
      "brown_mushroom", "red_mushroom_block", "pink_petals", "leaf_litter", "turtle_egg",
      "redstone_torch", "redstone_wall_torch", "lectern",
   };

   /** Окрестности режима тиков: блоки с тиком и то, на чем они держатся. */
   static final String[] TICK_PALETTE = {
      "stone", "dirt", "grass_block", "sand", "water", "glass", "oak_log", "oak_slab", "oak_fence",
      "netherrack", "soul_sand", "end_stone", "big_dripleaf",
      // отсюда блоки с тиком
      "farmland", "dirt_path", "cactus", "sugar_cane", "bamboo", "kelp", "kelp_plant", "weeping_vines",
      "weeping_vines_plant", "twisting_vines", "twisting_vines_plant", "cave_vines", "cave_vines_plant",
      "big_dripleaf_stem", "chorus_flower", "chorus_plant", "pale_hanging_moss", "pointed_dripstone",
      "sulfur_spike", "tube_coral", "tube_coral_block", "tube_coral_fan", "tube_coral_wall_fan",
      "fire_coral", "oak_leaves", "cherry_leaves", "observer", "scaffolding", "gravel", "anvil",
      "white_concrete_powder", "dragon_egg", "suspicious_sand",
   };

   /** Место первого блока с тиком в палитре. */
   static final int FIRST_TICKING = 13;

   /** Опоры и соседи окрестностей случайных тиков. */
   static final String[] RANDOM_SUPPORTS = {
      "stone", "dirt", "sand", "water", "lava", "glass", "oak_slab", "jungle_log", "soul_sand", "end_stone",
      "netherrack", "mud", "dripstone_block", "sulfur", "cauldron", "water_cauldron", "chorus_plant",
      "small_amethyst_bud", "medium_amethyst_bud", "large_amethyst_bud", "oxidized_copper",
   };

   /** Блоки со случайным тиком: тикает один из них. */
   static final String[] RANDOM_TICKING = {
      "grass_block", "mycelium", "crimson_nylium", "warped_nylium", "farmland", "ice", "snow", "oak_leaves",
      "cherry_leaves", "mangrove_leaves", "vine", "brown_mushroom", "red_mushroom", "budding_amethyst",
      "redstone_ore", "deepslate_redstone_ore", "bamboo_sapling", "bamboo", "wheat", "carrots", "potatoes",
      "beetroots", "torchflower_crop", "pitcher_crop", "pumpkin_stem", "melon_stem", "cocoa", "nether_wart",
      "sweet_berry_bush", "sugar_cane", "cactus", "kelp", "cave_vines", "weeping_vines", "twisting_vines",
      "chorus_flower", "turtle_egg", "closed_eyeblossom", "open_eyeblossom", "potted_closed_eyeblossom",
      "potted_open_eyeblossom", "dried_ghast", "mangrove_propagule", "oak_sapling", "pointed_dripstone",
      "sulfur_spike", "copper_block", "exposed_copper", "weathered_copper", "cut_copper_slab",
      "exposed_cut_copper_stairs", "copper_door", "exposed_copper_trapdoor", "weathered_copper_bulb",
      "copper_grate", "exposed_copper_lantern", "copper_bars", "copper_chain", "lightning_rod",
      "copper_chest", "copper_golem_statue",
   };

   /** Окрестности тиков жидкостей: жидкости, залитые и смываемые блоки, губка и соседи лавы. */
   static final String[] FLUID_PALETTE = {
      "stone", "dirt", "sand", "glass", "water", "lava", "water", "lava", "water", "oak_slab", "oak_stairs",
      "oak_fence", "cobblestone_wall", "glass_pane", "iron_bars", "oak_fence_gate", "oak_trapdoor", "oak_door",
      "ladder", "torch", "wall_torch", "snow", "short_grass", "poppy", "sugar_cane", "oak_sign", "kelp",
      "kelp_plant", "seagrass", "tall_seagrass", "blue_ice", "soul_soil", "soul_sand", "magma_block",
      "sponge", "barrier", "candle", "campfire", "lantern", "iron_chain", "white_carpet", "cake",
      "glow_lichen", "vine", "oak_leaves", "end_rod", "sea_pickle", "big_dripleaf", "lever", "stone_button",
      "bamboo", "bubble_column", "dried_ghast", "chest", "mangrove_roots", "pointed_dripstone",
      "redstone_torch", "redstone_wall_torch", "stone_pressure_plate", "comparator",
   };

   /** Предметы, поведение которых сервер пока не повторяет. */
   static final java.util.Set<String> SKIPPED = java.util.Set.of(
      // леса, вода под ногами и блоки только для операторов
      "scaffolding", "lily_pad", "frogspawn", "command_block", "chain_command_block",
      "repeating_command_block", "structure_block", "jigsaw", "test_block", "test_instance_block", "light",
      // вне Нижнего мира мокрая губка остается мокрой, проверять в ней нечего
      "wet_sponge");

   /**
    * Очередь обновлений ванили: изменения внутри ответа на соседа применяются после него. Блоки, чей
    * ответ соседям сервер еще не повторяет, не слышат.
    */
   static final class Updater extends net.minecraft.world.level.redstone.CollectingNeighborUpdater {
      private final MockLevel level;

      Updater(MockLevel level) {
         super(level, 1000000);
         this.level = level;
      }

      @Override
      public void updateNeighborsAtExceptFromFacing(BlockPos pos, Block block, Direction skip,
            net.minecraft.world.level.redstone.Orientation orientation) {
         for (Direction direction : NeighborUpdater.UPDATE_ORDER) {
            if (direction != skip) neighborChanged(pos.relative(direction), block, null);
         }
      }

      @Override
      public void neighborChanged(BlockPos pos, Block block, net.minecraft.world.level.redstone.Orientation orientation) {
         if (listens(level.getBlockState(pos).getBlock())) super.neighborChanged(pos, block, orientation);
      }

      /** Так компаратору сообщают о новом сигнале контейнера. */
      @Override
      public void neighborChanged(BlockState state, BlockPos pos, Block block,
            net.minecraft.world.level.redstone.Orientation orientation, boolean movedByPiston) {
         if (listens(state.getBlock())) super.neighborChanged(state, pos, block, orientation, movedByPiston);
      }

      /** Блоки, чей ответ соседям сервер повторяет. */
      private static final java.util.Set<String> ANSWERS = java.util.Set.of(
         "LiquidBlock", "SpongeBlock", "RedStoneWireBlock", "RedstoneTorchBlock", "DiodeBlock",
         "RedstoneLampBlock", "TrapDoorBlock", "DoorBlock", "FenceGateBlock", "CopperBulbBlock",
         "NoteBlock", "BellBlock", "HopperBlock", "DispenserBlock", "AbstractSkullBlock", "ShelfBlock", "BaseRailBlock",
         "CrafterBlock", "BigDripleafBlock", "PistonBaseBlock", "PistonHeadBlock");

      private static boolean listens(Block block) {
         for (Class<?> c = block.getClass(); c != BlockBehaviour.class; c = c.getSuperclass()) {
            if (ANSWERS.contains(c.getSimpleName())) return true;
            for (var m : c.getDeclaredMethods()) {
               if (m.getName().equals("neighborChanged")) return false;
            }
         }
         return true;
      }
   }

   /** Тот же генератор, что в тесте на стороне сервера. */
   static final class SplitMix {
      long state;

      SplitMix(long seed) {
         state = seed;
      }

      long next() {
         state += 0x9E3779B97F4A7C15L;
         long z = state;
         z = (z ^ (z >>> 30)) * 0xBF58476D1CE4E5B9L;
         z = (z ^ (z >>> 27)) * 0x94D049BB133111EBL;
         return z ^ (z >>> 31);
      }

      int below(int bound) {
         return (int) Long.remainderUnsigned(next(), bound);
      }
   }

   /** Место едущего блока в очереди шагов. */
   static final class Slot {
      final BlockPos pos;

      Slot(BlockPos pos) {
         this.pos = pos;
      }
   }

   /** Мир подменный: блоки и очереди тиков, без чанков и сущностей. Создается без конструктора. */
   static class MockLevel extends net.minecraft.server.level.ServerLevel {
      Map<BlockPos, BlockState> blocks;
      RandomSource mockRandom;
      List<LevelChunkTicks<Block>> queues;
      List<LevelChunkTicks<Fluid>> fluidQueues;
      private Updater updater;
      /** Время игры: идет только в схемах редстоуна. */
      long now;
      /** Блок-сущности компараторов и контейнеров там, где проверяются схемы. */
      Map<BlockPos, BlockEntity> entities;
      /** События блоков поршней и едущие блоки; тоже только в схемах. */
      java.util.LinkedHashSet<net.minecraft.world.level.BlockEventData> events;
      List<Slot> movers;
      /** Идут ли тики мира. */
      boolean handling;
      /** Все появившиеся сущности там, где они считаются. */
      List<Entity> added;
      /** Прозвучавшее: в схемах и щелчках. */
      List<String> heard;

      private void hear(Entity except, double x, double y, double z, SoundEvent sound, SoundSource source,
            float volume, float pitch) {
         if (heard == null) return;
         heard.add(sound.location() + " " + net.minecraft.util.Mth.floor(x) + " " + net.minecraft.util.Mth.floor(y)
               + " " + net.minecraft.util.Mth.floor(z) + " " + source.ordinal() + " " + Float.floatToIntBits(volume)
               + " " + Float.floatToIntBits(pitch) + " " + (except == null ? 0 : 1));
      }
      /** Последняя появившаяся сущность: падающий блок тикают вручную. */
      Entity spawned;
      /** Режим случайных тиков: свет по номеру случая, атрибуты по времени суток, сундуки. */
      boolean random;
      /** Режим роста деревьев: ульям нужна блок-сущность. */
      boolean growing;
      /** Порталам: высота измерения Нижнего мира. */
      boolean nether;
      long lightCase;
      int skyDarken;
      net.minecraft.world.attribute.EnvironmentAttributeSystem attributes;
      net.minecraft.world.level.gamerules.GameRules rules;
      net.minecraft.core.RegistryAccess registries;
      net.minecraft.server.MinecraftServer server;

      MockLevel() {
         super(null, null, null, null, null, null, false, 0L, null, false);
      }

      @Override
      public BlockState getBlockState(BlockPos pos) {
         if (pos.getY() < getMinY() || pos.getY() > getMaxY()) return Blocks.VOID_AIR.defaultBlockState();
         return blocks.getOrDefault(pos, Blocks.AIR.defaultBlockState());
      }

      @Override
      public FluidState getFluidState(BlockPos pos) {
         return getBlockState(pos).getFluidState();
      }

      @Override
      public boolean setBlock(BlockPos pos, BlockState state, int flags, int limit) {
         pos = pos.immutable();
         BlockState old = getBlockState(pos);
         if (old == state || pos.getY() < getMinY() || pos.getY() > getMaxY()) return false;
         blocks.put(pos, state);
         if (entities != null && !old.is(state.getBlock())) removeBlockEntity(pos);
         // как `LevelChunk.setBlockState`: убранные механизмы будят соседей дальше своих
         boolean changed = !old.is(state.getBlock());
         if ((changed || state.getBlock() instanceof net.minecraft.world.level.block.BaseRailBlock)
               && ((flags & 1) != 0 || (flags & 64) != 0)) {
            old.affectNeighborsAfterRemoval(this, pos, (flags & 64) != 0);
            if (!getBlockState(pos).is(state.getBlock())) return false;
         }
         state.onPlace(this, pos, old, (flags & 64) != 0);
         if (getBlockState(pos) != state) return true;
         if ((flags & 1) != 0) {
            updateNeighborsAt(pos, old.getBlock());
            if (state.hasAnalogOutputSignal()) updateNeighbourForOutputSignal(pos, state.getBlock());
         }
         if ((flags & 16) == 0 && limit > 0) {
            int neighbour = flags & -34;
            old.updateIndirectNeighbourShapes(this, pos, neighbour, limit - 1);
            state.updateNeighbourShapes(this, pos, neighbour, limit - 1);
            state.updateIndirectNeighbourShapes(this, pos, neighbour, limit - 1);
         }
         return true;
      }

      private Updater updater() {
         if (updater == null) updater = new Updater(this);
         return updater;
      }

      @Override
      public void neighborShapeChanged(Direction direction, BlockPos pos, BlockPos neighbourPos, BlockState neighbourState, int flags, int limit) {
         updater().shapeUpdate(direction, neighbourState, pos, neighbourPos, flags, limit);
      }

      @Override
      public void updateNeighborsAt(BlockPos pos, Block block) {
         updater().updateNeighborsAtExceptFromFacing(pos, block, null, null);
      }

      @Override
      public void updateNeighborsAtExceptFromFacing(BlockPos pos, Block block, Direction skip,
            net.minecraft.world.level.redstone.Orientation orientation) {
         updater().updateNeighborsAtExceptFromFacing(pos, block, skip, null);
      }

      @Override
      public void updateNeighborsAt(BlockPos pos, Block block, net.minecraft.world.level.redstone.Orientation orientation) {
         updateNeighborsAt(pos, block);
      }

      @Override
      public void neighborChanged(BlockPos pos, Block block, net.minecraft.world.level.redstone.Orientation orientation) {
         updater().neighborChanged(pos, block, orientation);
      }

      @Override
      public boolean destroyBlock(BlockPos pos, boolean drop, Entity breaker, int limit) {
         FluidState fluid = getFluidState(pos);
         return setBlock(pos, fluid.createLegacyBlock(), 3, limit);
      }

      @Override
      public void setBlockEntity(BlockEntity entity) {
         if (entities == null || !getBlockState(entity.getBlockPos()).hasBlockEntity()) return;
         BlockPos pos = entity.getBlockPos().immutable();
         entity.setLevel(this);
         entities.put(pos, entity);
         if (entity instanceof net.minecraft.world.level.block.piston.PistonMovingBlockEntity
               && movers.stream().noneMatch(s -> s.pos.equals(pos))) {
            movers.add(new Slot(pos));
         }
      }

      @Override
      public void removeBlockEntity(BlockPos pos) {
         if (entities == null) return;
         entities.remove(pos);
         movers.removeIf(s -> s.pos.equals(pos));
      }

      @Override
      public boolean isHandlingTick() {
         return handling;
      }

      /** События блоков, потом шаг едущих блоков; появившиеся на этом шаге ждут следующего. */
      void finishTick() {
         while (!events.isEmpty()) {
            var event = events.removeFirst();
            BlockState state = getBlockState(event.pos());
            if (state.is(event.block())) state.triggerEvent(this, event.pos(), event.paramA(), event.paramB());
         }
         handling = false;
         for (Slot slot : new java.util.ArrayList<>(movers)) {
            if (movers.stream().noneMatch(s -> s == slot)) continue;
            if (getBlockEntity(slot.pos) instanceof net.minecraft.world.level.block.piston.PistonMovingBlockEntity moving) {
               net.minecraft.world.level.block.piston.PistonMovingBlockEntity.tick(this, slot.pos,
                     getBlockState(slot.pos), moving);
            }
         }
      }

      @Override
      public void blockEntityChanged(BlockPos pos) {
         if (entities == null) super.blockEntityChanged(pos);
      }

      @Override
      public BlockEntity getBlockEntity(BlockPos pos) {
         BlockState state = getBlockState(pos);
         if (entities != null) {
            if (!(state.getBlock() instanceof net.minecraft.world.level.block.EntityBlock block)) return null;
            return entities.computeIfAbsent(pos.immutable(), p -> {
               BlockEntity made = block.newBlockEntity(p, state);
               if (made != null) made.setLevel(this);
               return made;
            });
         }
         // Колокол звонит только со своей блок-сущностью.
         if (state.getBlock() instanceof net.minecraft.world.level.block.BellBlock) {
            var bell = new net.minecraft.world.level.block.entity.BellBlockEntity(pos, state);
            bell.setLevel(this);
            return bell;
         }
         // Пчелы селятся в улей сразу при росте дерева; без мира он никому об этом не сообщает.
         if (growing && state.getBlock() instanceof net.minecraft.world.level.block.BeehiveBlock) {
            return new net.minecraft.world.level.block.entity.BeehiveBlockEntity(pos, state);
         }
         if (!random || !(state.getBlock() instanceof net.minecraft.world.level.block.ChestBlock)) return null;
         var chest = new net.minecraft.world.level.block.entity.ChestBlockEntity(pos, state);
         chest.setLevel(this);
         return chest;
      }

      @Override
      public int getBrightness(net.minecraft.world.level.LightLayer layer, BlockPos pos) {
         // деревья растут под открытым небом: света вокруг хватает всему
         if (growing) return layer == net.minecraft.world.level.LightLayer.SKY ? 15 : 0;
         int[] light = light(lightCase, pos);
         return light[layer == net.minecraft.world.level.LightLayer.SKY ? 0 : 1];
      }

      @Override
      public int getSkyDarken() {
         return skyDarken;
      }

      @Override
      public net.minecraft.world.attribute.EnvironmentAttributeSystem environmentAttributes() {
         return attributes;
      }

      // Вылупившаяся черепаха при создании спрашивает у сервера подписчиков отладки.
      @Override
      public net.minecraft.server.MinecraftServer getServer() {
         return server;
      }

      @Override
      public net.minecraft.world.level.gamerules.GameRules getGameRules() {
         return rules;
      }

      @Override
      public net.minecraft.core.RegistryAccess registryAccess() {
         return registries;
      }

      @Override
      public boolean isRainingAt(BlockPos pos) {
         return raining && super.isRainingAt(pos);
      }

      @Override
      public net.minecraft.core.Holder<net.minecraft.world.level.biome.Biome> getBiome(BlockPos pos) {
         return biome;
      }

      @Override
      public int getSeaLevel() {
         return 63;
      }

      @Override
      public void neighborChanged(BlockState state, BlockPos pos, Block block,
            net.minecraft.world.level.redstone.Orientation orientation, boolean movedByPiston) {
         updater().neighborChanged(state, pos, block, orientation, movedByPiston);
      }

      @Override
      public <T extends net.minecraft.core.particles.ParticleOptions> int sendParticles(T particle, double x, double y,
            double z, int count, double xDist, double yDist, double zDist, double speed) {
         return 0;
      }

      @Override
      public net.minecraft.world.flag.FeatureFlagSet enabledFeatures() {
         return net.minecraft.world.flag.FeatureFlags.DEFAULT_FLAGS;
      }

      @Override
      public int getHeight(net.minecraft.world.level.levelgen.Heightmap.Types type, int x, int z) {
         var pos = new BlockPos.MutableBlockPos();
         for (int y = getMaxY(); y >= getMinY(); y--) {
            if (type.isOpaque().test(getBlockState(pos.set(x, y, z)))) return y + 1;
         }
         return getMinY();
      }

      @Override
      public void sendBlockUpdated(BlockPos pos, BlockState old, BlockState current, int flags) {
      }

      @Override
      public int getMinY() {
         return nether ? 0 : -64;
      }

      @Override
      public int getHeight() {
         return nether ? 256 : 384;
      }

      @Override
      public RandomSource getRandom() {
         return mockRandom;
      }

      @Override
      public WorldBorder getWorldBorder() {
         return new WorldBorder();
      }

      // Тики копятся в очередях, задержка отсчитывается от нуля.
      @Override
      public long getGameTime() {
         return now;
      }

      // Сорвавшийся сталактит становится сущностью, ее здесь нет.
      @Override
      public int getNextEntityId() {
         return 1;
      }

      // Столкновения берут блоки у чанка: им служит сам мир.
      @Override
      public net.minecraft.world.level.BlockGetter getChunkForCollisions(int chunkX, int chunkZ) {
         return this;
      }

      @Override
      public List<net.minecraft.world.phys.shapes.VoxelShape> getEntityCollisions(Entity source, net.minecraft.world.phys.AABB box) {
         return List.of();
      }

      @Override
      public void playSound(Entity except, double x, double y, double z, SoundEvent sound, SoundSource source,
            float volume, float pitch) {
         hear(except, x, y, z, sound, source, volume, pitch);
      }

      @Override
      public void playSound(Entity except, double x, double y, double z, net.minecraft.core.Holder<SoundEvent> sound,
            SoundSource source, float volume, float pitch) {
         hear(except, x, y, z, sound.value(), source, volume, pitch);
      }

      @Override
      public void playSeededSound(Entity except, double x, double y, double z,
            net.minecraft.core.Holder<SoundEvent> sound, SoundSource source, float volume, float pitch, long seed) {
         hear(except, x, y, z, sound.value(), source, volume, pitch);
      }

      @Override
      public void broadcastEntityEvent(Entity entity, byte event) {
      }

      @Override
      public boolean addFreshEntity(Entity entity) {
         spawned = entity;
         if (added != null) added.add(entity);
         return true;
      }

      @Override
      public boolean isUnobstructed(Entity source, net.minecraft.world.phys.shapes.VoxelShape shape) {
         return true;
      }

      @Override
      public boolean isUnobstructed(BlockState state, BlockPos pos, CollisionContext context) {
         return true;
      }

      @Override
      public int getRawBrightness(BlockPos pos, int darkening) {
         if (!random && !weathered) return 15;
         int[] light = light(lightCase, pos);
         return Math.max(light[0] - darkening, light[1]);
      }

      @Override
      public boolean canSeeSky(BlockPos pos) {
         return !weathered || getBrightness(net.minecraft.world.level.LightLayer.SKY, pos) >= 15;
      }

      @Override
      public void playSound(Entity except, BlockPos pos, SoundEvent sound, SoundSource source, float volume, float pitch) {
         hear(except, pos.getX(), pos.getY(), pos.getZ(), sound, source, volume, pitch);
      }

      @Override
      public void levelEvent(Entity source, int type, BlockPos pos, int data) {
      }

      /** Места общих событий: их ждет только открытие портала Края. */
      List<BlockPos> globals;

      @Override
      public void globalLevelEvent(int type, BlockPos pos, int data) {
         if (globals != null) globals.add(pos.immutable());
      }

      @Override
      public void gameEvent(net.minecraft.core.Holder<net.minecraft.world.level.gameevent.GameEvent> event, Vec3 position,
            net.minecraft.world.level.gameevent.GameEvent.Context context) {
      }

      // Сущностей здесь нет: рамок перед компаратором тоже.
      @Override
      public <T extends Entity> List<T> getEntitiesOfClass(Class<T> type, net.minecraft.world.phys.AABB box,
            java.util.function.Predicate<? super T> predicate) {
         return new ArrayList<>();
      }

      // Ни защиты спавна, ни границы мира у ведра здесь нет.
      @Override
      public boolean mayInteract(Entity entity, BlockPos pos) {
         return true;
      }

      // Вне схем события блоков и узоры призыва (иссушитель, големы) мир не трогают.
      @Override
      public void blockEvent(BlockPos pos, Block block, int b0, int b1) {
         if (events != null) {
            events.add(new net.minecraft.world.level.BlockEventData(pos.immutable(), block, b0, b1));
         }
      }

      @Override
      public boolean hasChunk(int chunkX, int chunkZ) {
         return true;
      }

      /** Режим огня: рядом ли игрок и измерение с его вечными опорами. */
      boolean fireSpreads = true;
      net.minecraft.world.level.dimension.DimensionType dimension;
      /** Идет ли дождь и какой биом вокруг: для осадков и всего, что от них зависит. */
      boolean raining;
      /** Свет по номеру случая и там, где важно, видно ли небо. */
      boolean weathered;
      net.minecraft.core.Holder<net.minecraft.world.level.biome.Biome> biome;

      @Override
      public boolean canSpreadFireAround(BlockPos pos) {
         return fireSpreads;
      }

      @Override
      public net.minecraft.world.level.dimension.DimensionType dimensionType() {
         return dimension != null ? dimension : super.dimensionType();
      }

      @Override
      public boolean isRaining() {
         return raining;
      }

      @Override
      public net.minecraft.world.Difficulty getDifficulty() {
         return net.minecraft.world.Difficulty.NORMAL;
      }

      @Override
      public boolean isLoaded(BlockPos pos) {
         return pos.getY() >= getMinY() && pos.getY() <= getMaxY();
      }

      // Существ в подменном мире нет (дорожка и пашня вытолкнули бы их вверх).
      @Override
      public List<Entity> getEntities(Entity except, net.minecraft.world.phys.AABB box,
            java.util.function.Predicate<? super Entity> matching) {
         return new ArrayList<>();
      }

      @Override
      public <T extends Entity> void getEntities(net.minecraft.world.level.entity.EntityTypeTest<Entity, T> type,
            net.minecraft.world.phys.AABB box, java.util.function.Predicate<? super T> matching, List<? super T> output,
            int limit) {
      }
   }

   static final class MockPlayer extends Player {
      boolean sneaking;
      ItemStack stack;

      private MockPlayer() {
         super(null, null);
      }

      @Override
      public GameType gameMode() {
         return GameType.CREATIVE;
      }

      @Override
      public boolean isShiftKeyDown() {
         return sneaking;
      }

      @Override
      public boolean isSecondaryUseActive() {
         return sneaking;
      }

      @Override
      public float getViewXRot(float a) {
         return getXRot();
      }

      @Override
      public float getViewYRot(float a) {
         return getYRot();
      }

      @Override
      public boolean hasInfiniteMaterials() {
         return true;
      }

      @Override
      public boolean canUseGameMasterBlocks() {
         return false;
      }

      @Override
      public boolean preventsBlockDrops() {
         return true;
      }

      @Override
      public ItemStack getItemInHand(InteractionHand hand) {
         return hand == InteractionHand.MAIN_HAND ? stack : ItemStack.EMPTY;
      }

      @Override
      public ItemStack getItemBySlot(net.minecraft.world.entity.EquipmentSlot slot) {
         return slot == net.minecraft.world.entity.EquipmentSlot.MAINHAND ? stack : ItemStack.EMPTY;
      }

      @Override
      public void openTextEdit(SignBlockEntity sign, boolean front) {
      }

      @Override
      public double blockInteractionRange() {
         return 5.0;
      }
   }

   static sun.misc.Unsafe unsafe() {
      try {
         Field f = sun.misc.Unsafe.class.getDeclaredField("theUnsafe");
         f.setAccessible(true);
         return (sun.misc.Unsafe) f.get(null);
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
   }

   /** Пустые очереди тиков для четырех чанков вокруг начала координат. */
   static <T> List<LevelChunkTicks<T>> setTicks(net.minecraft.server.level.ServerLevel level, String name) {
      return setTicks(level, name, -1, 0);
   }

   static <T> List<LevelChunkTicks<T>> setTicks(net.minecraft.server.level.ServerLevel level, String name, int from, int to) {
      forgetToggles();
      LevelTicks<T> ticks = new LevelTicks<>(pos -> true);
      List<LevelChunkTicks<T>> queues = new ArrayList<>();
      for (int cx = from; cx <= to; cx++) {
         for (int cz = from; cz <= to; cz++) {
            LevelChunkTicks<T> queue = new LevelChunkTicks<>();
            ticks.addContainer(new ChunkPos(cx, cz), queue);
            queues.add(queue);
         }
      }
      try {
         Field f = net.minecraft.server.level.ServerLevel.class.getDeclaredField(name);
         f.setAccessible(true);
         unsafe().putObject(level, unsafe().objectFieldOffset(f), ticks);
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
      return queues;
   }

   /** Память о выключениях красных факелов общая на мир, а мир здесь один на все случаи. */
   static void forgetToggles() {
      try {
         Field f = net.minecraft.world.level.block.RedstoneTorchBlock.class.getDeclaredField("RECENT_TOGGLES");
         f.setAccessible(true);
         ((Map<?, ?>) f.get(null)).clear();
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
   }

   static void setRotation(Entity entity, String name, float value) {
      try {
         Field f = Entity.class.getDeclaredField(name);
         f.setAccessible(true);
         f.setFloat(entity, value);
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
   }

   /** Блок перехватывает щелчок сам: такому случаю нужен присед, иначе ваниль откроет меню. */
   static boolean reacts(Block block) {
      for (Class<?> c = block.getClass(); c != BlockBehaviour.class; c = c.getSuperclass()) {
         for (var m : c.getDeclaredMethods()) {
            if (m.getName().equals("useWithoutItem") || m.getName().equals("useItemOn")) return true;
         }
      }
      return false;
   }

   static void run(Path file, int cases, boolean ticking) throws IOException {
      OracleWorld.boot();
      List<Block> palette = new ArrayList<>();
      for (String name : ticking ? TICK_PALETTE : PALETTE) {
         Block block = BuiltInRegistries.BLOCK.getValue(net.minecraft.resources.Identifier.withDefaultNamespace(name));
         if (block == Blocks.AIR) throw new IllegalStateException("нет блока " + name);
         palette.add(block);
      }
      List<Item> items = new ArrayList<>();
      for (Item item : BuiltInRegistries.ITEM) {
         if (item instanceof BlockItem && !SKIPPED.contains(BuiltInRegistries.ITEM.getKey(item).getPath())) items.add(item);
      }
      StringBuilder out = new StringBuilder("palette");
      for (Block block : palette) out.append(' ').append(BuiltInRegistries.BLOCK.getKey(block));
      out.append('\n');
      MockLevel level = allocate(MockLevel.class);
      defaults(level);
      noDrops();
      MockPlayer player = allocate(MockPlayer.class);
      // Игрок стоит поодаль: на эталон его место не влияет.
      setField(player, "position", new Vec3(64.5, Y, 64.5));
      setField(player, "blockPosition", new BlockPos(64, Y, 64));
      // Ломая золото или сундук, ваниль ищет рядом пиглинов.
      setField(player, "bb", new net.minecraft.world.phys.AABB(64.2, Y, 64.2, 64.8, Y + 1.8, 64.8));
      Map<String, Integer> errors = new TreeMap<>();
      for (int n = 0; n < cases; n++) {
         SplitMix random = new SplitMix(n);
         Map<BlockPos, BlockState> blocks = neighbourhood(random, palette);
         level.blocks = new HashMap<>(blocks);
         level.mockRandom = RandomSource.create(n);
         level.queues = setTicks(level, "blockTicks");
         level.fluidQueues = setTicks(level, "fluidTicks");
         if (ticking) {
            BlockPos at = tickedCell(random, palette, FIRST_TICKING, level.blocks);
            blocks = new HashMap<>(level.blocks);
            try {
               level.getBlockState(at).tick(level, at, level.mockRandom);
            } catch (RuntimeException e) {
               fail(errors, e);
               continue;
            }
            out.append(n).append(' ').append(at.getX()).append(' ').append(at.getY()).append(' ').append(at.getZ());
            result(out, level, blocks);
            continue;
         }
         // Щелчок по непустой клетке внутреннего куба 3x3x3.
         BlockPos clicked = new BlockPos(0, Y, 0);
         for (int i = 0; i < 20; i++) {
            BlockPos p = new BlockPos(random.below(3) - 1, Y + random.below(3) - 1, random.below(3) - 1);
            if (!level.getBlockState(p).isAir()) {
               clicked = p;
               break;
            }
         }
         if (level.getBlockState(clicked).isAir()) {
            blocks.put(clicked, Blocks.STONE.defaultBlockState());
            level.blocks.put(clicked, Blocks.STONE.defaultBlockState());
         }
         Direction face = Direction.from3DDataValue(random.below(6));
         float hx = random.below(17) / 16.0F, hy = random.below(17) / 16.0F, hz = random.below(17) / 16.0F;
         if (face.getAxis() == Direction.Axis.X) hx = face.getStepX() > 0 ? 1 : 0;
         if (face.getAxis() == Direction.Axis.Y) hy = face.getStepY() > 0 ? 1 : 0;
         if (face.getAxis() == Direction.Axis.Z) hz = face.getStepZ() > 0 ? 1 : 0;
         float yaw = random.below(3600) / 10.0F - 180.0F;
         float pitch = random.below(1800) / 10.0F - 90.0F;
         boolean sneaking = random.below(8) == 0;
         Item item = items.get(random.below(items.size()));
         if (reacts(level.getBlockState(clicked).getBlock())) sneaking = true;

         player.sneaking = sneaking;
         player.stack = new ItemStack(item);
         setRotation(player, "yRot", yaw);
         setRotation(player, "xRot", pitch);
         setField(player, "level", level);
         Vec3 location = new Vec3(clicked.getX() + (double) hx, clicked.getY() + (double) hy, clicked.getZ() + (double) hz);
         var hit = new BlockHitResult(location, face, clicked, false);
         level.heard = new ArrayList<>();
         // Каждый четвертый случай ломает блок вместо щелчка.
         boolean dig = n % 4 == 3;
         String key = dig ? "dig" : BuiltInRegistries.ITEM.getKey(item).toString();
         try {
            if (dig) {
               // Порядок `ServerPlayerGameMode.destroyBlock` в творческом режиме.
               BlockState state = level.getBlockState(clicked);
               BlockState adjusted = state.getBlock().playerWillDestroy(level, clicked, state, player);
               if (level.removeBlock(clicked, false)) {
                  state.getBlock().destroy(level, clicked, adjusted);
               }
            } else {
               ((BlockItem) item).place(new BlockPlaceContext(player, InteractionHand.MAIN_HAND, player.stack, hit));
            }
         } catch (RuntimeException e) {
            fail(errors, e);
            continue;
         }
         out.append(n).append(' ').append(key).append(' ')
            .append(clicked.getX()).append(' ').append(clicked.getY()).append(' ').append(clicked.getZ()).append(' ')
            .append(face.get3DDataValue()).append(' ')
            .append(hx).append(' ').append(hy).append(' ').append(hz).append(' ')
            .append(yaw).append(' ').append(pitch).append(' ').append(sneaking ? 1 : 0);
         result(out, level, blocks);
         // звуки идут четвертой частью строки
         out.setLength(out.length() - 1);
         out.append(" |");
         for (String sound : level.heard) out.append(' ').append(sound);
         out.append('\n');
         level.heard = null;
      }
      errors.forEach((what, count) -> System.out.println("не выполнено " + count + ": " + what));
      Files.createDirectories(file.getParent());
      Files.writeString(file, out.toString());
   }

   /**
    * Смытое водой и впитанное губкой не роняет вещей: таблиц добычи у подменного мира нет. Вода
    * смывает и то, чего не было в палитре: например камень, в который только что застыла лава.
    */
   /** Порталы: щелчки огнивом по рамке, поломка открытого портала, постройка выхода и поиск рамки. */
   static void runPortal(Path file, int cases, int terrains) throws IOException {
      OracleWorld.boot();
      noDrops();
      MockLevel level = allocate(MockLevel.class);
      defaults(level);
      // порталу от измерения нужны название и высота для построек
      var overworld = new net.minecraft.world.level.dimension.DimensionType(false, true, false, false, 1.0, -64, 384, 384,
         BuiltInRegistries.BLOCK.getOrThrow(net.minecraft.tags.BlockTags.INFINIBURN_OVERWORLD), 0.0F, null, null, null, null,
         null, java.util.Optional.empty());
      var nether = new net.minecraft.world.level.dimension.DimensionType(false, false, true, false, 8.0, 0, 256, 128,
         BuiltInRegistries.BLOCK.getOrThrow(net.minecraft.tags.BlockTags.INFINIBURN_NETHER), 0.1F, null, null, null, null,
         null, java.util.Optional.empty());
      level.biome = biome(biomes(), "plains");
      MockPlayer player = allocate(MockPlayer.class);
      var abilities = new net.minecraft.world.entity.player.Abilities();
      abilities.instabuild = true;
      setFinal(Player.class, player, "abilities", abilities);
      setField(player, "position", new Vec3(64.5, Y, 64.5));
      setField(player, "blockPosition", new BlockPos(64, Y, 64));
      StringBuilder out = new StringBuilder("palette\n");
      Map<String, Integer> errors = new TreeMap<>();
      for (int n = 0; n < cases + terrains; n++) {
         SplitMix random = new SplitMix(n);
         int kind = n < cases ? n % 2 : 2;
         boolean inNether = kind == 2 && random.below(3) == 0;
         level.nether = inNether;
         level.dimension = inNether ? nether : overworld;
         setFinal(net.minecraft.world.level.Level.class, level, "dimension",
            inNether ? net.minecraft.world.level.Level.NETHER : net.minecraft.world.level.Level.OVERWORLD);
         // в Нижнем мире лава быстрая: это атрибут измерения
         level.attributes = net.minecraft.world.attribute.EnvironmentAttributeSystem.builder()
            .addConstantLayer(net.minecraft.world.attribute.EnvironmentAttributes.FAST_LAVA, base -> inNether)
            .build();
         level.queues = setTicks(level, "blockTicks", -2, 1);
         level.fluidQueues = setTicks(level, "fluidTicks", -2, 1);
         level.mockRandom = RandomSource.create(n);
         level.lightCase = n;
         try {
            if (kind == 2) {
               int floor;
               if (inNether) floor = random.below(4) == 0 ? 112 + random.below(16) : 30 + random.below(60);
               else if (random.below(6) == 0) floor = -61 + random.below(6);
               else floor = random.below(8) == 0 ? 300 + random.below(18) : 55 + random.below(30);
               int style = random.below(5);
               level.blocks = terrain(random, floor, style);
               Map<BlockPos, BlockState> before = new HashMap<>(level.blocks);
               BlockPos origin = new BlockPos(random.below(7) - 3, floor + random.below(13) - 4, random.below(7) - 3);
               boolean xAxis = random.below(2) == 0;
               var made = new net.minecraft.world.level.portal.PortalForcer(level)
                  .createPortal(origin, xAxis ? Direction.Axis.X : Direction.Axis.Z);
               out.append(n).append(" 2 ").append(origin.getX()).append(' ').append(origin.getY()).append(' ')
                  .append(origin.getZ()).append(' ').append(xAxis ? 1 : 0).append(' ').append(inNether ? 1 : 0).append(" |");
               if (made.isPresent()) {
                  BlockPos corner = made.get().minCorner;
                  out.append(' ').append(corner.getX()).append(' ').append(corner.getY()).append(' ').append(corner.getZ());
               }
               out.append(" |");
               changes(out, level.blocks, before);
               ticks(out, level);
               continue;
            }
            portalFrame(out, random, level, player, n, kind);
         } catch (RuntimeException e) {
            fail(errors, e);
         }
      }
      for (int n = cases + terrains; n < cases + terrains + cases; n++) {
         portalRectangle(out, new SplitMix(n), n);
      }
      errors.forEach((what, count) -> System.out.println("не выполнено " + count + ": " + what));
      Files.createDirectories(file.getParent());
      Files.writeString(file, out.toString());
   }

   /**
    * Порталы Края: глаз в рамку кольца с поворотами и изъянами (вид 0) и обсидиановая площадка на
    * случайном окружении (вид 1).
    */
   static void runEndPortal(Path file, int cases) throws IOException {
      OracleWorld.boot();
      noDrops();
      MockLevel level = allocate(MockLevel.class);
      defaults(level);
      level.biome = biome(biomes(), "plains");
      setFinal(net.minecraft.world.level.Level.class, level, "dimension", net.minecraft.world.level.Level.OVERWORLD);
      level.dimension = new net.minecraft.world.level.dimension.DimensionType(false, true, false, false, 1.0, -64, 384, 384,
         BuiltInRegistries.BLOCK.getOrThrow(net.minecraft.tags.BlockTags.INFINIBURN_OVERWORLD), 0.0F, null, null, null, null,
         null, java.util.Optional.empty());
      MockPlayer player = allocate(MockPlayer.class);
      var abilities = new net.minecraft.world.entity.player.Abilities();
      abilities.instabuild = true;
      setFinal(Player.class, player, "abilities", abilities);
      StringBuilder out = new StringBuilder("palette\n");
      Map<String, Integer> errors = new TreeMap<>();
      for (int n = 0; n < cases; n++) {
         SplitMix random = new SplitMix(n);
         level.queues = setTicks(level, "blockTicks", -2, 1);
         level.fluidQueues = setTicks(level, "fluidTicks", -2, 1);
         level.mockRandom = RandomSource.create(n);
         level.lightCase = n;
         level.blocks = new HashMap<>();
         level.globals = new ArrayList<>();
         try {
            if (n % 4 == 3) {
               platform(out, random, level, n);
            } else {
               eyeInFrame(out, random, level, player, n);
            }
         } catch (RuntimeException e) {
            fail(errors, e);
         }
      }
      errors.forEach((what, count) -> System.out.println("не выполнено " + count + ": " + what));
      Files.createDirectories(file.getParent());
      Files.writeString(file, out.toString());
   }

   /** Что попадается вокруг рамок и на месте площадки. Рельсов нет: подменный мир не слышит их соседей. */
   private static BlockState debris(SplitMix random) {
      Block[] blocks = {
         Blocks.STONE, Blocks.END_STONE, Blocks.OBSIDIAN, Blocks.WATER, Blocks.LAVA, Blocks.TORCH, Blocks.SAND,
         Blocks.OAK_FENCE, Blocks.GRASS_BLOCK, Blocks.SHORT_GRASS, Blocks.END_ROD, Blocks.CHORUS_PLANT, Blocks.GLASS,
         Blocks.COBBLESTONE_WALL, Blocks.END_PORTAL_FRAME, Blocks.SNOW, Blocks.CACTUS
      };
      return blocks[random.below(blocks.length)].defaultBlockState();
   }

   private static void eyeInFrame(StringBuilder out, SplitMix random, MockLevel level, MockPlayer player, int n) {
      Direction forwards = Direction.DOWN, up = Direction.SOUTH;
      // часть колец стоит боком: поиск узора перебирает все повороты
      if (random.below(8) == 0) {
         do {
            forwards = Direction.from3DDataValue(random.below(6));
            up = Direction.from3DDataValue(random.below(6));
         } while (forwards == up || forwards == up.getOpposite());
      }
      BlockPos start = new BlockPos(random.below(5), Y + random.below(3), random.below(5));
      boolean damaged = random.below(3) == 0;
      List<BlockPos> ring = new ArrayList<>();
      for (int row = 0; row < 5; row++) {
         for (int column = 0; column < 5; column++) {
            boolean innerColumn = column > 0 && column < 4, innerRow = row > 0 && row < 4;
            Direction facing = null;
            if (row == 0 && innerColumn) facing = Direction.NORTH;
            else if (row == 4 && innerColumn) facing = Direction.SOUTH;
            else if (column == 0 && innerRow) facing = Direction.WEST;
            else if (column == 4 && innerRow) facing = Direction.EAST;
            BlockPos p = rotate(start, forwards, up, column, row);
            if (facing == null) {
               if (random.below(4) == 0) level.blocks.put(p, debris(random));
               continue;
            }
            boolean eye = true;
            if (damaged && random.below(10) == 0) facing = Direction.from2DDataValue(random.below(4));
            if (damaged && random.below(10) == 0) eye = false;
            if (damaged && random.below(30) == 0) {
               if (random.below(2) == 0) level.blocks.put(p, debris(random));
               continue;
            }
            level.blocks.put(p, Blocks.END_PORTAL_FRAME.defaultBlockState()
               .setValue(net.minecraft.world.level.block.EndPortalFrameBlock.FACING, facing)
               .setValue(net.minecraft.world.level.block.EndPortalFrameBlock.HAS_EYE, eye));
            ring.add(p);
         }
      }
      for (int i = 0; i < 12; i++) {
         BlockPos p = start.offset(random.below(9) - 6, random.below(4) - 1, random.below(9) - 6);
         level.blocks.putIfAbsent(p, debris(random));
      }
      BlockPos clicked = start.offset(random.below(3) - 1, 0, random.below(3) - 1);
      if (!ring.isEmpty() && random.below(12) != 0) {
         clicked = ring.get(random.below(ring.size()));
         BlockState frame = level.blocks.get(clicked);
         if (random.below(12) != 0) {
            level.blocks.put(clicked, frame.setValue(net.minecraft.world.level.block.EndPortalFrameBlock.HAS_EYE, false));
         }
      }
      Map<BlockPos, BlockState> before = new HashMap<>(level.blocks);
      player.stack = new ItemStack(Items.ENDER_EYE, 16);
      setField(player, "level", level);
      var hit = new BlockHitResult(Vec3.atCenterOf(clicked), Direction.UP, clicked, false);
      Items.ENDER_EYE.useOn(new net.minecraft.world.item.context.UseOnContext(
         level, player, InteractionHand.MAIN_HAND, player.stack, hit) {
      });
      out.append(n).append(" 0 ").append(clicked.getX()).append(' ').append(clicked.getY()).append(' ').append(clicked.getZ());
      for (BlockPos p : level.globals) {
         out.append(' ').append(p.getX()).append(' ').append(p.getY()).append(' ').append(p.getZ());
      }
      out.append(" |");
      changes(out, before, new HashMap<>());
      out.append(" |");
      changes(out, level.blocks, before);
      ticks(out, level);
   }

   /** `BlockPattern.translateAndRotate` для плоского узора. */
   private static BlockPos rotate(BlockPos origin, Direction forwards, Direction up, int right, int down) {
      var side = new net.minecraft.core.Vec3i(forwards.getStepX(), forwards.getStepY(), forwards.getStepZ())
         .cross(new net.minecraft.core.Vec3i(up.getStepX(), up.getStepY(), up.getStepZ()));
      return origin.offset(
         up.getStepX() * -down + side.getX() * right,
         up.getStepY() * -down + side.getY() * right,
         up.getStepZ() * -down + side.getZ() * right);
   }

   private static void platform(StringBuilder out, SplitMix random, MockLevel level, int n) {
      BlockPos origin = new BlockPos(random.below(5) - 2, Y + random.below(3), random.below(5) - 2);
      int density = 10 + random.below(70);
      for (int y = -3; y <= 4; y++) {
         for (int z = -4; z <= 4; z++) {
            for (int x = -4; x <= 4; x++) {
               if (random.below(100) < density) level.blocks.put(origin.offset(x, y, z), debris(random));
            }
         }
      }
      Map<BlockPos, BlockState> before = new HashMap<>(level.blocks);
      net.minecraft.world.level.levelgen.feature.EndPlatformFeature.createEndPlatform(level, origin, true);
      out.append(n).append(" 1 ").append(origin.getX()).append(' ').append(origin.getY()).append(' ').append(origin.getZ())
         .append(" |");
      changes(out, before, new HashMap<>());
      out.append(" |");
      changes(out, level.blocks, before);
      ticks(out, level);
   }

   /**
    * Вид 3: наибольший прямоугольник из клеток в плоскости портала и место игрока в нем
    * (`BlockUtil.getLargestRectangleAround`, `PortalShape.getRelativePosition`).
    */
   static void portalRectangle(StringBuilder out, SplitMix random, int n) {
      boolean xAxis = random.below(2) == 0;
      int width = random.below(10) == 0 ? 20 + random.below(6) : 1 + random.below(7);
      int height = random.below(10) == 0 ? 20 + random.below(6) : 1 + random.below(7);
      int density = 60 + random.below(41);
      var cells = new java.util.LinkedHashSet<BlockPos>();
      for (int v = 0; v < height; v++) {
         for (int u = 0; u < width; u++) {
            if (random.below(100) < density) cells.add(framed(xAxis, u, v, 0));
         }
      }
      BlockPos center = framed(xAxis, random.below(width), random.below(height), 0);
      cells.add(center);
      Direction.Axis axis = xAxis ? Direction.Axis.X : Direction.Axis.Z;
      var found = net.minecraft.util.BlockUtil.getLargestRectangleAround(center, axis, 21, Direction.Axis.Y, 21, cells::contains);
      // координаты и размеры игрока в тысячных долях блока
      int[] at = {random.below(6000) - 2000, random.below(6000) - 1000, random.below(3000) - 1000};
      BlockPos corner = found.minCorner;
      Vec3 position = new Vec3(
         (xAxis ? corner.getX() * 1000 + at[0] : corner.getX() * 1000 + at[2]) / 1000.0,
         (corner.getY() * 1000 + at[1]) / 1000.0,
         (xAxis ? corner.getZ() * 1000 + at[2] : corner.getZ() * 1000 + at[0]) / 1000.0);
      float body = random.below(2) == 0 ? 1.8F : 1.5F;
      Vec3 relative = net.minecraft.world.level.portal.PortalShape.getRelativePosition(
         found, axis, position, net.minecraft.world.entity.EntityDimensions.scalable(0.6F, body));
      out.append(n).append(" 3 ").append(xAxis ? 1 : 0).append(' ').append(center.getX()).append(' ').append(center.getY())
         .append(' ').append(center.getZ()).append(' ').append(body == 1.8F ? 0 : 1).append(" |");
      for (BlockPos p : cells) out.append(' ').append(p.getX()).append(' ').append(p.getY()).append(' ').append(p.getZ());
      out.append(" |").append(' ').append(corner.getX()).append(' ').append(corner.getY()).append(' ').append(corner.getZ())
         .append(' ').append(found.axis1Size).append(' ').append(found.axis2Size)
         .append(" |").append(' ').append(position.x).append(' ').append(position.y).append(' ').append(position.z)
         .append(' ').append(relative.x).append(' ').append(relative.y).append(' ').append(relative.z).append('\n');
   }

   /** Рамка с дырами и помехами, затем огниво (вид 0) или поломка клетки открытого портала (вид 1). */
   static void portalFrame(StringBuilder out, SplitMix random, MockLevel level, MockPlayer player, int n, int kind) {
      boolean xAxis = random.below(2) == 0;
      int width = random.below(8) == 0 ? 19 + random.below(4) : 1 + random.below(5);
      int height = random.below(8) == 0 ? 19 + random.below(4) : 2 + random.below(4);
      if (width > 4 && height > 5) height = 2 + random.below(4);
      BlockState obsidian = Blocks.OBSIDIAN.defaultBlockState();
      BlockState portal = Blocks.NETHER_PORTAL.defaultBlockState()
         .setValue(net.minecraft.world.level.block.NetherPortalBlock.AXIS, xAxis ? Direction.Axis.X : Direction.Axis.Z);
      level.blocks = new HashMap<>();
      // у части рамок выбиты блоки, у части внутри что-то лежит
      boolean damaged = random.below(4) == 0;
      boolean cluttered = random.below(5) == 0;
      for (int v = -1; v <= height; v++) {
         for (int u = -1; u <= width; u++) {
            boolean sideU = u == -1 || u == width;
            boolean sideV = v == -1 || v == height;
            BlockPos p = framed(xAxis, u, v, 0);
            BlockState state = null;
            if (sideU || sideV) {
               if (sideU && sideV && random.below(2) == 0) continue;
               int roll = damaged ? random.below(12) : 2;
               if (roll != 0) state = roll == 1 ? Blocks.STONE.defaultBlockState() : obsidian;
            } else if (kind == 1) {
               if (random.below(60) != 0) state = portal;
            } else if (cluttered) {
               int roll = random.below(20);
               if (roll == 0) state = Blocks.FIRE.defaultBlockState();
               else if (roll == 1) state = portal;
               else if (roll == 2) state = Blocks.STONE.defaultBlockState();
               else if (roll == 3) state = Blocks.SHORT_GRASS.defaultBlockState();
               else if (roll == 4) state = Blocks.WATER.defaultBlockState();
            }
            if (state != null) level.blocks.put(p, state);
         }
      }
      for (int i = 0; i < 6; i++) {
         BlockPos p = framed(xAxis, random.below(width + 4) - 2, random.below(height + 4) - 2, random.below(3) - 1);
         BlockState state = random.below(3) == 0 ? Blocks.STONE.defaultBlockState() : obsidian;
         // внутрь рамки помехи не кладутся
         int u = xAxis ? p.getX() : p.getZ(), v = p.getY() - Y, w = xAxis ? p.getZ() : p.getX();
         if (w == 0 && u >= 0 && u < width && v >= 0 && v < height) continue;
         level.blocks.putIfAbsent(p, state);
      }
      Map<BlockPos, BlockState> before = new HashMap<>(level.blocks);
      out.append(n).append(' ').append(kind);
      if (kind == 0) {
         BlockPos target = framed(xAxis, random.below(width), random.below(3) == 0 ? random.below(height) : 0, 0);
         if (random.below(8) == 0) target = target.relative(Direction.from3DDataValue(random.below(6)));
         int face = random.below(6);
         BlockPos clicked = target.relative(Direction.from3DDataValue(face).getOpposite());
         setRotation(player, "yRot", random.below(3600) / 10.0F - 180.0F);
         player.stack = new ItemStack(Items.FLINT_AND_STEEL);
         setField(player, "level", level);
         var hit = new BlockHitResult(Vec3.atCenterOf(clicked), Direction.from3DDataValue(face), clicked, false);
         Items.FLINT_AND_STEEL.useOn(new net.minecraft.world.item.context.UseOnContext(
            level, player, InteractionHand.MAIN_HAND, player.stack, hit) {
         });
         out.append(' ').append(clicked.getX()).append(' ').append(clicked.getY()).append(' ').append(clicked.getZ())
            .append(' ').append(face).append(' ').append(player.getDirection().get3DDataValue());
      } else {
         BlockPos target = framed(xAxis, random.below(width + 2) - 1, random.below(height + 2) - 1,
            random.below(6) == 0 ? random.below(3) - 1 : 0);
         int action = random.below(6);
         BlockState state = switch (action) {
            case 2 -> Blocks.STONE.defaultBlockState();
            case 3 -> obsidian;
            case 4 -> Blocks.WATER.defaultBlockState();
            case 5 -> portal.setValue(net.minecraft.world.level.block.NetherPortalBlock.AXIS,
               xAxis ? Direction.Axis.Z : Direction.Axis.X);
            default -> null;
         };
         if (state == null) level.destroyBlock(target, false);
         else level.setBlock(target, state, 3);
         out.append(' ').append(target.getX()).append(' ').append(target.getY()).append(' ').append(target.getZ())
            .append(' ').append(state == null ? -1 : Block.BLOCK_STATE_REGISTRY.getId(state));
      }
      out.append(" |");
      changes(out, before, new HashMap<>());
      out.append(" |");
      changes(out, level.blocks, before);
      ticks(out, level);
   }

   /** Клетка рамки: вдоль портала, вверх и поперек него. */
   static BlockPos framed(boolean xAxis, int u, int v, int w) {
      return new BlockPos(xAxis ? u : w, Y + v, xAxis ? w : u);
   }

   /** Рельеф для выходного портала; тот же строит тест сервера. */
   static Map<BlockPos, BlockState> terrain(SplitMix random, int floor, int style) {
      Map<BlockPos, BlockState> blocks = new HashMap<>();
      BlockState stone = Blocks.STONE.defaultBlockState();
      for (int z = -19; z <= 19; z++) {
         for (int x = -19; x <= 19; x++) {
            int roll = random.below(100);
            int top = floor;
            boolean ground = true;
            if (style == 0) {
               if (roll < 12) top += random.below(3) - 1;
            } else if (style == 1) {
               top += random.below(5) - 2;
            } else if (style == 2) {
               ground = roll < 30;
               top += random.below(2);
            } else if (style == 4) {
               ground = roll < 3;
            } else {
               top -= 1;
            }
            if (ground) {
               for (int y = top - 3; y <= top; y++) blocks.put(new BlockPos(x, y, z), stone);
            }
            if (style == 3 && roll < 70) blocks.put(new BlockPos(x, top + 1, z), Blocks.WATER.defaultBlockState());
            int extra = random.below(200);
            BlockPos above = new BlockPos(x, top + 1, z);
            if (extra < 6) {
               blocks.put(above, Blocks.SHORT_GRASS.defaultBlockState());
            } else if (extra < 9) {
               blocks.put(above, Blocks.WATER.defaultBlockState());
               blocks.put(above.above(), Blocks.WATER.defaultBlockState());
            } else if (extra < 10) {
               blocks.put(above, Blocks.LAVA.defaultBlockState());
            } else if (extra < 16) {
               blocks.put(above.above(1 + random.below(6)), stone);
            } else if (extra < 18) {
               blocks.put(above.above(random.below(3)), Blocks.OAK_LEAVES.defaultBlockState());
            } else if (extra < 20) {
               blocks.put(above, Blocks.TORCH.defaultBlockState());
            } else if (extra < 22) {
               blocks.put(above, Blocks.SMOOTH_STONE_SLAB.defaultBlockState());
            } else if (extra < 23) {
               blocks.put(above.above(2), Blocks.SAND.defaultBlockState());
            } else if (extra < 24) {
               blocks.put(above, Blocks.FIRE.defaultBlockState());
            } else if (extra < 30) {
               blocks.put(above.above(7), stone);
               blocks.put(above.above(8), stone);
            }
         }
      }
      return blocks;
   }

   static void noDrops() {
      for (Block block : BuiltInRegistries.BLOCK) {
         setFinal(BlockBehaviour.class, block, "drops", java.util.Optional.empty());
      }
   }

   /** Правила и атрибуты по умолчанию: без них жидкости и губка не работают. */
   static void defaults(MockLevel level) {
      level.rules = new net.minecraft.world.level.gamerules.GameRules(net.minecraft.world.flag.FeatureFlags.DEFAULT_FLAGS);
      level.attributes = net.minecraft.world.attribute.EnvironmentAttributeSystem.builder().build();
   }

   /** Уровень жидкости для эталона: чаще источник. */
   static BlockState leveled(SplitMix random, Block liquid) {
      int pick = random.below(24);
      return liquid.defaultBlockState().setValue(LiquidBlock.LEVEL, pick < 8 ? 0 : pick - 8);
   }

   /**
    * Тики жидкостей: настоящий {@code FluidState.tick} клетки в середине окрестности. Строка
    * `случай x y z | клетки, заданные поверх окрестности | изменения | тики`.
    */
   static void runFluid(Path file, int cases) throws IOException {
      OracleWorld.boot();
      List<Block> palette = new ArrayList<>();
      for (String name : FLUID_PALETTE) palette.add(block(name));
      noDrops();
      MockLevel level = allocate(MockLevel.class);
      defaults(level);
      StringBuilder out = new StringBuilder("palette");
      for (Block block : palette) out.append(' ').append(BuiltInRegistries.BLOCK.getKey(block));
      out.append('\n');
      BlockPos at = new BlockPos(0, Y, 0);
      Map<String, Integer> errors = new TreeMap<>();
      for (int n = 0; n < cases; n++) {
         SplitMix random = new SplitMix(n);
         Map<BlockPos, BlockState> start = neighbourhood(random, palette);
         level.blocks = new HashMap<>(start);
         // вода окрестности всегда источник, здесь нужны все уровни
         for (var p : BlockPos.betweenClosed(-RADIUS, Y - RADIUS, -RADIUS, RADIUS, Y + RADIUS, RADIUS)) {
            Block there = level.getBlockState(p).getBlock();
            if (there instanceof LiquidBlock) level.blocks.put(p.immutable(), leveled(random, there));
         }
         level.blocks.put(at, ticked(random, palette));
         // компаратор без опоры убирает `neighborChanged`; здесь его слышат только жидкости и губка
         for (var p : level.blocks.keySet().stream().filter(p -> level.getBlockState(p).is(Blocks.COMPARATOR)).toList()) {
            if (p.below().equals(at)) level.blocks.put(p, Blocks.STONE.defaultBlockState());
            else level.blocks.put(p.below(), Blocks.STONE.defaultBlockState());
         }
         level.queues = setTicks(level, "blockTicks");
         level.fluidQueues = setTicks(level, "fluidTicks");
         level.mockRandom = RandomSource.create(n);
         Map<BlockPos, BlockState> before = new HashMap<>(level.blocks);
         try {
            BlockState state = level.getBlockState(at);
            state.getFluidState().tick(level, at, state);
         } catch (RuntimeException e) {
            fail(errors, e);
            continue;
         }
         out.append(n).append(' ').append(at.getX()).append(' ').append(at.getY()).append(' ').append(at.getZ()).append(" |");
         changes(out, before, start);
         out.append(" |");
         changes(out, level.blocks, before);
         ticks(out, level);
      }
      errors.forEach((what, count) -> System.out.println("не выполнено " + count + ": " + what));
      Files.createDirectories(file.getParent());
      Files.writeString(file, out.toString());
   }

   /**
    * Постобработка отмеченной генерацией клетки ({@code LevelChunk.postProcessGeneration}): тик
    * жидкости, затем у самой жидкости пузырьковый столб, а у блока обновление формы по соседям.
    * Формат строк как у тиков жидкостей.
    */
   static void runPost(Path file, int cases) throws IOException {
      OracleWorld.boot();
      List<Block> palette = new ArrayList<>();
      for (String name : FLUID_PALETTE) palette.add(block(name));
      List<Block> marked = new ArrayList<>(palette);
      for (String name : MARKED) marked.add(block(name));
      noDrops();
      MockLevel level = allocate(MockLevel.class);
      defaults(level);
      StringBuilder out = new StringBuilder("palette");
      for (Block block : palette) out.append(' ').append(BuiltInRegistries.BLOCK.getKey(block));
      out.append('\n');
      BlockPos at = new BlockPos(0, Y, 0);
      Map<String, Integer> errors = new TreeMap<>();
      for (int n = 0; n < cases; n++) {
         SplitMix random = new SplitMix(n);
         Map<BlockPos, BlockState> start = neighbourhood(random, palette);
         level.blocks = new HashMap<>(start);
         for (var p : BlockPos.betweenClosed(-RADIUS, Y - RADIUS, -RADIUS, RADIUS, Y + RADIUS, RADIUS)) {
            Block there = level.getBlockState(p).getBlock();
            if (there instanceof LiquidBlock) level.blocks.put(p.immutable(), leveled(random, there));
         }
         level.blocks.put(at, markedCell(random, marked));
         for (var p : level.blocks.keySet().stream().filter(p -> level.getBlockState(p).is(Blocks.COMPARATOR)).toList()) {
            if (p.below().equals(at)) level.blocks.put(p, Blocks.STONE.defaultBlockState());
            else level.blocks.put(p.below(), Blocks.STONE.defaultBlockState());
         }
         level.queues = setTicks(level, "blockTicks");
         level.fluidQueues = setTicks(level, "fluidTicks");
         level.mockRandom = RandomSource.create(n);
         Map<BlockPos, BlockState> before = new HashMap<>(level.blocks);
         try {
            BlockState state = level.getBlockState(at);
            var fluid = state.getFluidState();
            if (!fluid.isEmpty()) fluid.tick(level, at, state);
            if (state.getBlock() instanceof LiquidBlock) {
               state.tick(level, at, level.getRandom());
            } else {
               BlockState updated = Block.updateFromNeighbourShapes(state, level, at);
               if (updated != state) level.setBlock(at, updated, 276);
            }
         } catch (RuntimeException e) {
            fail(errors, e);
            continue;
         }
         out.append(n).append(' ').append(at.getX()).append(' ').append(at.getY()).append(' ').append(at.getZ()).append(" |");
         changes(out, before, start);
         out.append(" |");
         changes(out, level.blocks, before);
         ticks(out, level);
      }
      errors.forEach((what, count) -> System.out.println("не выполнено " + count + ": " + what));
      Files.createDirectories(file.getParent());
      Files.writeString(file, out.toString());
   }

   /** Что ведро набирает и обо что целится: добавка к окрестностям жидкостей. */
   static final String[] BUCKET_EXTRA = {
      "powder_snow", "composter", "cauldron", "hopper", "scaffolding", "fern", "cobweb", "end_portal", "conduit",
   };

   /**
    * Щелчок ведром: настоящий {@code BucketItem.use} из случайной точки в случайную клетку рядом с
    * серединой окрестности. Строка `случай предмет x y z yaw pitch присед набранное | клетки поверх
    * окрестности | изменения | тики`.
    */
   static void runBucket(Path file, int cases) throws IOException {
      OracleWorld.boot();
      List<Block> palette = new ArrayList<>();
      for (String name : FLUID_PALETTE) palette.add(block(name));
      for (String name : BUCKET_EXTRA) palette.add(block(name));
      noDrops();
      MockLevel level = allocate(MockLevel.class);
      defaults(level);
      MockPlayer player = allocate(MockPlayer.class);
      var abilities = new net.minecraft.world.entity.player.Abilities();
      abilities.instabuild = true;
      abilities.mayBuild = true;
      setFinal(Player.class, player, "abilities", abilities);
      setField(player, "level", level);
      Item[] buckets = {Items.BUCKET, Items.WATER_BUCKET, Items.LAVA_BUCKET};
      StringBuilder out = new StringBuilder("palette");
      for (Block block : palette) out.append(' ').append(BuiltInRegistries.BLOCK.getKey(block));
      out.append('\n');
      Map<String, Integer> errors = new TreeMap<>();
      for (int n = 0; n < cases; n++) {
         SplitMix random = new SplitMix(n);
         Map<BlockPos, BlockState> start = neighbourhood(random, palette);
         level.blocks = new HashMap<>(start);
         for (var p : BlockPos.betweenClosed(-RADIUS, Y - RADIUS, -RADIUS, RADIUS, Y + RADIUS, RADIUS)) {
            Block there = level.getBlockState(p).getBlock();
            if (there instanceof LiquidBlock) level.blocks.put(p.immutable(), leveled(random, there));
         }
         // как у тиков жидкостей: компаратору нужна опора
         for (var p : level.blocks.keySet().stream().filter(p -> level.getBlockState(p).is(Blocks.COMPARATOR)).toList()) {
            level.blocks.put(p.below(), Blocks.STONE.defaultBlockState());
         }
         level.queues = setTicks(level, "blockTicks");
         level.fluidQueues = setTicks(level, "fluidTicks");
         level.mockRandom = RandomSource.create(n);
         level.heard = new ArrayList<>();
         Map<BlockPos, BlockState> before = new HashMap<>(level.blocks);

         Item item = buckets[random.below(3)];
         double x = random.below(97) / 16.0 - 3, y = Y - 2 + random.below(97) / 16.0, z = random.below(97) / 16.0 - 3;
         double dx = random.below(48) / 16.0 - 1 - x, dy = Y - 1 + random.below(48) / 16.0 - y;
         double dz = random.below(48) / 16.0 - 1 - z;
         float yaw = (float) Math.toDegrees(Math.atan2(-dx, dz));
         float pitch = (float) -Math.toDegrees(Math.atan2(dy, Math.sqrt(dx * dx + dz * dz)));
         boolean sneaking = random.below(4) == 0;

         // глаза мнимого игрока там же, где он сам: высота глаз у него нулевая
         setField(player, "position", new Vec3(x, y, z));
         setField(player, "blockPosition", BlockPos.containing(x, y, z));
         setRotation(player, "yRot", yaw);
         setRotation(player, "xRot", pitch);
         player.sneaking = sneaking;
         player.stack = new ItemStack(item);
         var inventory = new net.minecraft.world.entity.player.Inventory(player,
               new net.minecraft.world.entity.EntityEquipment());
         setFinal(Player.class, player, "inventory", inventory);
         String given = "-";
         try {
            try {
               item.use(level, player, InteractionHand.MAIN_HAND);
            } catch (ClassCastException e) {
               // набрав жидкость, ваниль сообщает о достижении серверному игроку: мир уже изменен
               if (item != Items.BUCKET || inventory.isEmpty()) throw e;
            }
         } catch (RuntimeException e) {
            fail(errors, e);
            continue;
         }
         if (item == Items.BUCKET) {
            for (ItemStack stack : inventory) {
               if (!stack.isEmpty()) given = BuiltInRegistries.ITEM.getKey(stack.getItem()).toString();
            }
         }
         out.append(n).append(' ').append(BuiltInRegistries.ITEM.getKey(item)).append(' ')
            .append(x).append(' ').append(y).append(' ').append(z).append(' ')
            .append(yaw).append(' ').append(pitch).append(' ').append(sneaking ? 1 : 0).append(' ').append(given)
            .append(" |");
         changes(out, before, start);
         out.append(" |");
         changes(out, level.blocks, before);
         ticks(out, level);
         heard(out, level);
      }
      errors.forEach((what, count) -> System.out.println("не выполнено " + count + ": " + what));
      Files.createDirectories(file.getParent());
      Files.writeString(file, out.toString());
   }

   /** Звуки случая идут еще одной частью строки. */
   static void heard(StringBuilder out, MockLevel level) {
      out.setLength(out.length() - 1);
      out.append(" |");
      for (String sound : level.heard) out.append(' ').append(sound);
      out.append('\n');
   }

   /** Что помечает генерация сверх жидкостей: соединяющиеся блоки построек, грибы и наросты. */
   static final String[] MARKED = {
      "nether_brick_fence", "spruce_fence", "dark_oak_fence", "pale_oak_fence", "acacia_fence", "birch_fence",
      "jungle_fence", "brown_mushroom", "red_mushroom", "sculk_vein", "soul_fire",
   };

   /** Отмеченная клетка: чаще жидкость, иначе любое состояние блока из списка. */
   static BlockState markedCell(SplitMix random, List<Block> marked) {
      int roll = random.below(100);
      if (roll < 30) return leveled(random, Blocks.WATER);
      if (roll < 45) return leveled(random, Blocks.LAVA);
      var states = marked.get(random.below(marked.size())).getStateDefinition().getPossibleStates();
      return states.get(random.below(states.size()));
   }

   /** Клетка, которой тикнет жидкость: вода, лава или залитый блок. */
   static BlockState ticked(SplitMix random, List<Block> palette) {
      int roll = random.below(100);
      if (roll < 50) return leveled(random, Blocks.WATER);
      if (roll < 85) return leveled(random, Blocks.LAVA);
      var states = palette.get(random.below(palette.size())).getStateDefinition().getPossibleStates();
      BlockState state = states.get(random.below(states.size()));
      if (state.hasProperty(net.minecraft.world.level.block.state.properties.BlockStateProperties.WATERLOGGED)) {
         state = state.setValue(net.minecraft.world.level.block.state.properties.BlockStateProperties.WATERLOGGED, true);
      }
      return state.getFluidState().isEmpty() ? leveled(random, Blocks.WATER) : state;
   }

   /** Небесный и блочный свет клетки в случайных тиках; тест сервера считает так же. */
   static int[] light(long n, BlockPos pos) {
      long v = new SplitMix(n * 0x100000001B3L + pos.getX() * 0x10001L + pos.getY() * 0x101L + pos.getZ()).next();
      int sky = (v & 1) == 0 ? 15 : (int) (v >>> 8 & 15);
      int block = (v & 2) == 0 ? 0 : (int) (v >>> 16 & 15);
      return new int[] {sky, block};
   }

   /**
    * Случайные тики: настоящий {@code BlockState.randomTick} одного блока окрестности. Строка
    * `случай x y z время зерно | клетки, заданные поверх окрестности | изменения | тики`.
    */
   static void runRandom(Path file, int cases) throws IOException {
      OracleWorld.boot();
      List<Block> palette = new ArrayList<>();
      for (String name : RANDOM_SUPPORTS) palette.add(block(name));
      int first = palette.size();
      for (String name : RANDOM_TICKING) palette.add(block(name));
      // Без выпадающих предметов: они берут случайные числа мира, а сущностей на сервере еще нет.
      for (Block block : palette) setFinal(BlockBehaviour.class, block, "drops", java.util.Optional.empty());

      MockLevel level = allocate(MockLevel.class);
      level.random = true;
      level.server = allocate(net.minecraft.server.dedicated.DedicatedServer.class);
      level.rules = new net.minecraft.world.level.gamerules.GameRules(net.minecraft.world.flag.FeatureFlags.DEFAULT_FLAGS);
      level.registries = net.minecraft.core.RegistryAccess.fromRegistryOfRegistries(BuiltInRegistries.REGISTRY);

      var timeline = net.minecraft.data.registries.VanillaRegistries.createLookup()
         .lookupOrThrow(net.minecraft.core.registries.Registries.TIMELINE)
         .getOrThrow(net.minecraft.world.timeline.Timelines.OVERWORLD_DAY)
         .value();
      long[] time = {0};
      net.minecraft.world.clock.ClockManager clocks = clock -> time[0];
      var sky = timeline.createTrackSampler(net.minecraft.world.attribute.EnvironmentAttributes.SKY_LIGHT_LEVEL, clocks);
      var creaking = timeline.createTrackSampler(net.minecraft.world.attribute.EnvironmentAttributes.CREAKING_ACTIVE, clocks);
      var blossom = timeline.createTrackSampler(net.minecraft.world.attribute.EnvironmentAttributes.EYEBLOSSOM_OPEN, clocks);
      var turtle = timeline.createTrackSampler(net.minecraft.world.attribute.EnvironmentAttributes.TURTLE_EGG_HATCH_CHANCE, clocks);

      StringBuilder out = new StringBuilder("palette");
      for (Block block : palette) out.append(' ').append(BuiltInRegistries.BLOCK.getKey(block));
      out.append('\n');
      Map<String, Integer> errors = new TreeMap<>();
      for (int n = 0; n < cases; n++) {
         SplitMix random = new SplitMix(n);
         Map<BlockPos, BlockState> start = neighbourhood(random, palette);
         level.blocks = new HashMap<>(start);
         level.queues = setTicks(level, "blockTicks");
         level.fluidQueues = setTicks(level, "fluidTicks");
         level.lightCase = n;

         int dayTime = random.below(24000);
         time[0] = dayTime;
         // новый номер тика сбрасывает кэш выборки
         int tick = n + 1;
         float skyLevel = sky.applyTimeBased(net.minecraft.world.attribute.EnvironmentAttributes.SKY_LIGHT_LEVEL.defaultValue(), tick);
         float hatch = turtle.applyTimeBased(net.minecraft.world.attribute.EnvironmentAttributes.TURTLE_EGG_HATCH_CHANCE.defaultValue(), tick);
         var open = blossom.applyTimeBased(net.minecraft.util.TriState.DEFAULT, tick);
         boolean awake = creaking.applyTimeBased(false, tick);
         level.skyDarken = (int) (15.0F - skyLevel);
         level.attributes = net.minecraft.world.attribute.EnvironmentAttributeSystem.builder()
            .addConstantLayer(net.minecraft.world.attribute.EnvironmentAttributes.EYEBLOSSOM_OPEN, base -> open)
            .addConstantLayer(net.minecraft.world.attribute.EnvironmentAttributes.CREAKING_ACTIVE, base -> awake)
            .addConstantLayer(net.minecraft.world.attribute.EnvironmentAttributes.TURTLE_EGG_HATCH_CHANCE, base -> hatch)
            .build();

         BlockPos at = tickedCell(random, palette, first, level.blocks);
         prepare(random, level, at);
         long seed = luck(random, level.getBlockState(at), n);
         Map<BlockPos, BlockState> before = new HashMap<>(level.blocks);
         level.mockRandom = RandomSource.create(seed);
         try {
            BlockState state = level.getBlockState(at);
            if (state.isRandomlyTicking()) state.randomTick(level, at, level.mockRandom);
         } catch (RuntimeException e) {
            fail(errors, e);
            continue;
         }
         out.append(n).append(' ').append(at.getX()).append(' ').append(at.getY()).append(' ').append(at.getZ())
            .append(' ').append(dayTime).append(' ').append(seed).append(" |");
         changes(out, before, start);
         out.append(" |");
         changes(out, level.blocks, before);
         ticks(out, level);
      }
      errors.forEach((what, count) -> System.out.println("не выполнено " + count + ": " + what));
      Files.createDirectories(file.getParent());
      Files.writeString(file, out.toString());
   }

   static net.minecraft.core.HolderLookup.RegistryLookup<net.minecraft.world.level.biome.Biome> biomes() {
      return net.minecraft.data.registries.VanillaRegistries.createLookup()
         .lookupOrThrow(net.minecraft.core.registries.Registries.BIOME);
   }

   static net.minecraft.core.Holder<net.minecraft.world.level.biome.Biome> biome(
         net.minecraft.core.HolderLookup.RegistryLookup<net.minecraft.world.level.biome.Biome> biomes, String name) {
      return biomes.getOrThrow(net.minecraft.resources.ResourceKey.create(net.minecraft.core.registries.Registries.BIOME,
         net.minecraft.resources.Identifier.withDefaultNamespace(name)));
   }

   /** Что мерзнет, держит снег или наполняется под дождем, и что этому мешает. */
   static final String[] WEATHER_PALETTE = {
      "stone", "water", "lava", "glass", "ice", "packed_ice", "snow", "snow_block", "powder_snow", "cauldron",
      "water_cauldron", "powder_snow_cauldron", "lava_cauldron", "oak_leaves", "oak_slab", "oak_stairs", "oak_fence",
      "torch", "barrier", "honey_block", "soul_sand", "mud", "moss_carpet", "farmland", "wheat", "grass_block",
      "kelp_plant", "seagrass",
   };

   /** Крайние по климату биомы: дождь, снег, сухо и замерзающий местами океан. */
   static final String[] WEATHER_BIOMES = {
      "plains", "snowy_plains", "desert", "frozen_ocean", "deep_frozen_ocean", "snowy_taiga", "jagged_peaks",
      "frozen_river",
   };

   /**
    * Осадки: настоящий {@code ServerLevel.tickPrecipitation} в одной колонке и, при `case % 4 == 3`,
    * случайный тик пашни под дождем. Строка
    * `случай вид x y z дождь биом | клетки поверх окрестности | изменения | тики`.
    */
   static void runWeather(Path file, int cases) throws IOException {
      OracleWorld.boot();
      List<Block> palette = new ArrayList<>();
      for (String name : WEATHER_PALETTE) palette.add(block(name));
      noDrops();
      MockLevel level = allocate(MockLevel.class);
      defaults(level);
      level.weathered = true;
      var biomes = biomes();
      StringBuilder out = new StringBuilder("palette");
      for (Block block : palette) out.append(' ').append(BuiltInRegistries.BLOCK.getKey(block));
      out.append('\n');
      Map<String, Integer> errors = new TreeMap<>();
      for (int n = 0; n < cases; n++) {
         SplitMix random = new SplitMix(n);
         Map<BlockPos, BlockState> start = neighbourhood(random, palette);
         level.blocks = new HashMap<>(start);
         level.queues = setTicks(level, "blockTicks");
         level.fluidQueues = setTicks(level, "fluidTicks");
         level.lightCase = n;
         int kind = n % 4 == 3 ? 1 : 0;
         BlockPos at = new BlockPos(random.below(3) - 1, Y - random.below(2), random.below(3) - 1);
         boolean raining = random.below(4) != 0;
         String biome = WEATHER_BIOMES[random.below(WEATHER_BIOMES.length)];
         // сверху часто вода или котел: иначе замерзать и наполняться нечему
         int top = random.below(8);
         if (kind == 0 && top < 4) {
            for (int y = Y + RADIUS; y > at.getY(); y--) {
               level.blocks.put(new BlockPos(at.getX(), y, at.getZ()), Blocks.AIR.defaultBlockState());
            }
            level.blocks.put(at, top < 2 ? Blocks.WATER.defaultBlockState()
               : top == 2 ? Blocks.CAULDRON.defaultBlockState() : Blocks.SNOW.defaultBlockState());
         } else if (kind == 1) {
            level.blocks.put(at, leveled7(random, Blocks.FARMLAND));
         }
         Map<BlockPos, BlockState> before = new HashMap<>(level.blocks);
         level.raining = raining;
         level.biome = biome(biomes, biome);
         level.mockRandom = RandomSource.create(n);
         try {
            if (kind == 0) level.tickPrecipitation(at);
            else level.getBlockState(at).randomTick(level, at, level.mockRandom);
         } catch (RuntimeException e) {
            fail(errors, e);
            continue;
         }
         out.append(n).append(' ').append(kind).append(' ')
            .append(at.getX()).append(' ').append(at.getY()).append(' ').append(at.getZ()).append(' ')
            .append(raining ? 1 : 0).append(' ').append(biome).append(" |");
         changes(out, before, start);
         result(out, level, before);
      }
      errors.forEach((what, count) -> System.out.println("не выполнено " + count + ": " + what));
      Files.createDirectories(file.getParent());
      Files.writeString(file, out.toString());
   }

   /** Пашня случайной влажности. */
   static BlockState leveled7(SplitMix random, Block farmland) {
      return farmland.defaultBlockState()
         .setValue(net.minecraft.world.level.block.FarmlandBlock.MOISTURE, random.below(8));
   }

   /** Горючее, негорючее, вечные опоры огня, свечи с кострами и жидкости. */
   static final String[] FIRE_PALETTE = {
      "stone", "netherrack", "magma_block", "soul_sand", "soul_soil", "obsidian", "glass", "oak_planks", "oak_log",
      "oak_leaves", "white_wool", "hay_block", "bookshelf", "coal_block", "short_grass", "tall_grass", "white_carpet",
      "oak_fence", "oak_slab", "oak_stairs", "oak_door", "vine", "scaffolding", "bamboo", "dried_kelp_block",
      "campfire", "candle", "candle_cake", "sand", "cobweb", "fire", "soul_fire", "water", "lava",
   };

   /**
    * Огонь: тик {@code FireBlock}, случайный тик лавы и огниво. Строка
    * `случай вид x y z грань рядом_игрок быстрое_выгорание | клетки поверх окрестности | изменения | тики`.
    */
   static void runFire(Path file, int cases) throws IOException {
      OracleWorld.boot();
      List<Block> palette = new ArrayList<>();
      for (String name : FIRE_PALETTE) palette.add(block(name));
      noDrops();
      MockLevel level = allocate(MockLevel.class);
      defaults(level);
      // из настроек измерения огню нужны только вечные опоры
      level.dimension = new net.minecraft.world.level.dimension.DimensionType(false, true, false, false, 1.0, -64, 384, 384,
         BuiltInRegistries.BLOCK.getOrThrow(net.minecraft.tags.BlockTags.INFINIBURN_OVERWORLD), 0.0F, null, null, null, null,
         null, java.util.Optional.empty());
      var biomes = biomes();
      level.weathered = true;
      MockPlayer player = allocate(MockPlayer.class);
      var abilities = new net.minecraft.world.entity.player.Abilities();
      abilities.instabuild = true;
      setFinal(Player.class, player, "abilities", abilities);
      setField(player, "position", new Vec3(64.5, Y, 64.5));
      setField(player, "blockPosition", new BlockPos(64, Y, 64));
      StringBuilder out = new StringBuilder("palette");
      for (Block block : palette) out.append(' ').append(BuiltInRegistries.BLOCK.getKey(block));
      out.append('\n');
      Map<String, Integer> errors = new TreeMap<>();
      for (int n = 0; n < cases; n++) {
         SplitMix random = new SplitMix(n);
         Map<BlockPos, BlockState> start = neighbourhood(random, palette);
         level.blocks = new HashMap<>(start);
         level.queues = setTicks(level, "blockTicks");
         level.fluidQueues = setTicks(level, "fluidTicks");
         int kind = n % 4 == 3 ? 2 : n % 4 == 2 ? 1 : 0;
         BlockPos at = new BlockPos(random.below(3) - 1, Y - random.below(2), random.below(3) - 1);
         int face = random.below(6);
         boolean spreads = random.below(8) != 0;
         boolean burnout = random.below(4) == 0;
         float yaw = random.below(3600) / 10.0F - 180.0F;
         // дождь не идет в пустыне и не бывает дождем в холодном биоме
         boolean raining = random.below(3) == 0;
         String biome = burnout ? "jungle" : new String[] {"plains", "plains", "desert", "snowy_plains"}[random.below(4)];
         level.raining = raining;
         level.biome = biome(biomes, biome);
         level.lightCase = n;
         if (kind == 0) {
            var states = Blocks.FIRE.getStateDefinition().getPossibleStates();
            BlockState fire = states.get(random.below(states.size()));
            if (random.below(4) == 0) fire = fire.setValue(net.minecraft.world.level.block.FireBlock.AGE, 15);
            level.blocks.put(at, fire);
         } else if (kind == 1) {
            level.blocks.put(at, leveled(random, Blocks.LAVA));
         } else if (level.getBlockState(at).isAir() && random.below(4) != 0) {
            level.blocks.put(at, Blocks.STONE.defaultBlockState());
         }
         Map<BlockPos, BlockState> before = new HashMap<>(level.blocks);
         level.mockRandom = RandomSource.create(n);
         level.heard = new ArrayList<>();
         level.fireSpreads = spreads;
         level.attributes = net.minecraft.world.attribute.EnvironmentAttributeSystem.builder()
            .addConstantLayer(net.minecraft.world.attribute.EnvironmentAttributes.INCREASED_FIRE_BURNOUT, base -> burnout)
            .build();
         try {
            BlockState state = level.getBlockState(at);
            if (kind == 0) {
               state.tick(level, at, level.mockRandom);
            } else if (kind == 1) {
               // как `ServerLevel.tickChunk`: тик блока и тик жидкости
               state.randomTick(level, at, level.mockRandom);
               state.getFluidState().randomTick(level, at, level.mockRandom);
            } else {
               Item lighter = n % 8 == 7 ? Items.FIRE_CHARGE : Items.FLINT_AND_STEEL;
               player.stack = new ItemStack(lighter);
               setRotation(player, "yRot", yaw);
               setField(player, "level", level);
               var hit = new BlockHitResult(Vec3.atCenterOf(at), Direction.from3DDataValue(face), at, false);
               lighter.useOn(new net.minecraft.world.item.context.UseOnContext(
                  level, player, InteractionHand.MAIN_HAND, player.stack, hit) {
               });
            }
         } catch (RuntimeException e) {
            fail(errors, e);
            continue;
         }
         out.append(n).append(' ').append(kind).append(' ')
            .append(at.getX()).append(' ').append(at.getY()).append(' ').append(at.getZ()).append(' ')
            .append(face).append(' ').append(spreads ? 1 : 0).append(' ').append(burnout ? 1 : 0).append(' ')
            .append(raining ? 1 : 0).append(' ').append(biome).append(" |");
         changes(out, before, start);
         result(out, level, before);
         heard(out, level);
      }
      errors.forEach((what, count) -> System.out.println("не выполнено " + count + ": " + what));
      Files.createDirectories(file.getParent());
      Files.writeString(file, out.toString());
   }

   /** Блоки, что принимают костную муку и растут без генерации фич. */
   static final String[] BONEMEALED = {
      "wheat", "carrots", "potatoes", "beetroots", "torchflower_crop", "pitcher_crop", "pumpkin_stem", "melon_stem",
      "cocoa", "sweet_berry_bush", "oak_sapling", "mangrove_propagule", "mangrove_leaves", "bamboo_sapling", "bamboo",
      "cave_vines", "cave_vines_plant", "kelp", "kelp_plant", "weeping_vines", "weeping_vines_plant", "twisting_vines",
      "twisting_vines_plant", "bush", "firefly_bush", "short_dry_grass", "tall_dry_grass", "short_grass", "fern",
      "pink_petals", "wildflowers", "sunflower", "rose_bush", "rooted_dirt", "pale_hanging_moss", "pale_moss_carpet",
      "seagrass", "sea_pickle", "netherrack", "big_dripleaf", "big_dripleaf_stem", "small_dripleaf",
   };

   /** Соседи удобряемых блоков сверх опор случайных тиков. */
   static final String[] BONE_SUPPORTS = {
      "grass_block", "farmland", "clay", "tube_coral_block", "crimson_nylium", "warped_nylium", "oak_fence",
      "oak_stairs", "snow",
   };

   /**
    * Костная мука: настоящий {@code BoneMealItem.growCrop} по одному блоку окрестности. Строка
    * `случай x y z зерно принята | клетки, заданные поверх окрестности | изменения | тики`.
    */
   static void runBoneMeal(Path file, int cases) throws IOException {
      OracleWorld.boot();
      List<Block> palette = new ArrayList<>();
      for (String name : RANDOM_SUPPORTS) palette.add(block(name));
      for (String name : BONE_SUPPORTS) palette.add(block(name));
      int first = palette.size();
      for (String name : BONEMEALED) palette.add(block(name));
      noDrops();
      MockLevel level = allocate(MockLevel.class);
      level.random = true;
      level.server = allocate(net.minecraft.server.dedicated.DedicatedServer.class);
      // саженцу нужна настроенная фича дерева
      level.registries = StructureOracle.registries();
      defaults(level);
      StringBuilder out = new StringBuilder("palette");
      for (Block block : palette) out.append(' ').append(BuiltInRegistries.BLOCK.getKey(block));
      out.append('\n');
      Map<String, Integer> errors = new TreeMap<>();
      for (int n = 0; n < cases; n++) {
         SplitMix random = new SplitMix(n);
         Map<BlockPos, BlockState> start = neighbourhood(random, palette);
         level.blocks = new HashMap<>(start);
         level.queues = setTicks(level, "blockTicks");
         level.fluidQueues = setTicks(level, "fluidTicks");
         level.lightCase = n;
         BlockPos at = tickedCell(random, palette, first, level.blocks);
         prepareFed(random, level, at);
         long seed = n + 1_000_003L * random.below(1000);
         Map<BlockPos, BlockState> before = new HashMap<>(level.blocks);
         level.mockRandom = RandomSource.create(seed);
         boolean applied;
         try {
            applied = net.minecraft.world.item.BoneMealItem.growCrop(new ItemStack(Items.BONE_MEAL), level, at);
         } catch (RuntimeException e) {
            fail(errors, e);
            continue;
         }
         out.append(n).append(' ').append(at.getX()).append(' ').append(at.getY()).append(' ').append(at.getZ())
            .append(' ').append(seed).append(' ').append(applied ? 1 : 0).append(" |");
         changes(out, before, start);
         out.append(" |");
         changes(out, level.blocks, before);
         ticks(out, level);
      }
      errors.forEach((what, count) -> System.out.println("не выполнено " + count + ": " + what));
      Files.createDirectories(file.getParent());
      Files.writeString(file, out.toString());
   }

   /** Обстановка, в которой удобряемому блоку есть куда расти. */
   static void prepareFed(SplitMix random, MockLevel level, BlockPos at) {
      // Каждый четвертый случай остается со случайной окрестностью.
      if (random.below(4) == 0) return;
      Map<BlockPos, BlockState> blocks = level.blocks;
      BlockState state = blocks.get(at);
      BlockPos below = at.below(), above = at.above();
      BlockState air = Blocks.AIR.defaultBlockState();
      BlockState water = Blocks.WATER.defaultBlockState();
      String name = BuiltInRegistries.BLOCK.getKey(state.getBlock()).getPath();
      switch (name) {
         case "wheat", "carrots", "potatoes", "beetroots", "torchflower_crop", "pumpkin_stem", "melon_stem" -> {
            blocks.put(below, any(random, Blocks.FARMLAND));
            for (Direction d : Direction.Plane.HORIZONTAL) {
               if (random.below(2) == 0) continue;
               blocks.put(at.relative(d), air);
               blocks.put(below.relative(d), random.below(2) == 0 ? Blocks.DIRT.defaultBlockState() : any(random, Blocks.FARMLAND));
            }
         }
         case "pitcher_crop" -> {
            blocks.put(below, any(random, Blocks.FARMLAND));
            blocks.put(above, random.below(3) == 0 ? any(random, state.getBlock()) : air);
         }
         case "oak_sapling", "mangrove_propagule", "sweet_berry_bush" -> {
            blocks.put(below, Blocks.GRASS_BLOCK.defaultBlockState());
            blocks.put(above, air);
         }
         case "bamboo_sapling", "bamboo" -> {
            blocks.put(below, Blocks.GRASS_BLOCK.defaultBlockState());
            if (name.equals("bamboo")) {
               for (int i = 1; i <= random.below(4); i++) blocks.put(at.below(i), any(random, state.getBlock()));
               int up = random.below(3);
               for (int i = 1; i <= up; i++) blocks.put(at.above(i), any(random, state.getBlock()));
               blocks.put(at.above(up + 1), air);
               blocks.put(at.above(up + 2), air);
            } else {
               blocks.put(above, air);
            }
         }
         case "mangrove_leaves", "rooted_dirt" -> blocks.put(below, air);
         case "cave_vines", "weeping_vines", "cave_vines_plant", "weeping_vines_plant" -> {
            boolean cave = name.startsWith("cave");
            Block head = cave ? Blocks.CAVE_VINES : Blocks.WEEPING_VINES;
            blocks.put(above, Blocks.STONE.defaultBlockState());
            int length = 0;
            if (name.endsWith("plant")) {
               length = 1 + random.below(2);
               for (int i = 1; i < length; i++) blocks.put(at.below(i), state);
               blocks.put(at.below(length), random.below(5) == 0 ? air : any(random, head));
            }
            for (int i = 1; i <= 4; i++) blocks.put(at.below(length + i), air);
         }
         case "twisting_vines", "twisting_vines_plant", "kelp", "kelp_plant" -> {
            boolean kelp = name.startsWith("kelp");
            Block head = kelp ? Blocks.KELP : Blocks.TWISTING_VINES;
            BlockState open = kelp ? water : air;
            blocks.put(below, kelp ? Blocks.STONE.defaultBlockState() : Blocks.NETHERRACK.defaultBlockState());
            int length = 0;
            if (name.endsWith("plant")) {
               length = 1 + random.below(2);
               for (int i = 1; i < length; i++) blocks.put(at.above(i), state);
               blocks.put(at.above(length), random.below(5) == 0 ? open : any(random, head));
            }
            for (int i = 1; i <= 4; i++) blocks.put(at.above(length + i), open);
         }
         case "bush", "firefly_bush", "short_dry_grass", "tall_dry_grass" -> {
            Block soil = name.contains("dry") ? Blocks.SAND : Blocks.DIRT;
            blocks.put(below, soil.defaultBlockState());
            for (Direction d : Direction.Plane.HORIZONTAL) {
               if (random.below(3) == 0) continue;
               blocks.put(at.relative(d), air);
               blocks.put(below.relative(d), soil.defaultBlockState());
            }
         }
         case "short_grass", "fern", "pink_petals", "wildflowers", "sunflower", "rose_bush" -> {
            blocks.put(below, Blocks.DIRT.defaultBlockState());
            blocks.put(above, air);
         }
         case "pale_hanging_moss" -> {
            blocks.put(above, Blocks.STONE.defaultBlockState());
            int length = random.below(3);
            for (int i = 1; i <= length; i++) blocks.put(at.below(i), any(random, state.getBlock()));
            blocks.put(at.below(length + 1), air);
         }
         case "pale_moss_carpet" -> {
            blocks.put(below, Blocks.STONE.defaultBlockState());
            blocks.put(above, air);
            for (Direction d : Direction.Plane.HORIZONTAL) {
               if (random.below(2) == 0) continue;
               blocks.put(at.relative(d), Blocks.STONE.defaultBlockState());
               blocks.put(above.relative(d), Blocks.STONE.defaultBlockState());
            }
         }
         case "seagrass" -> {
            blocks.put(below, Blocks.STONE.defaultBlockState());
            blocks.put(above, water);
         }
         case "sea_pickle" -> {
            for (int x = -2; x <= 2; x++) {
               for (int z = -2; z <= 2; z++) {
                  for (int y = -2; y <= 0; y++) {
                     BlockPos p = at.offset(x, y, z);
                     if (p.equals(at)) continue;
                     int roll = random.below(4);
                     blocks.put(p, roll < 2 ? water : roll == 2 ? Blocks.TUBE_CORAL_BLOCK.defaultBlockState() : air);
                  }
               }
            }
            blocks.put(below, Blocks.TUBE_CORAL_BLOCK.defaultBlockState());
            blocks.put(at, state.setValue(net.minecraft.world.level.block.SeaPickleBlock.WATERLOGGED, random.below(8) != 0));
         }
         case "netherrack" -> {
            blocks.put(above, any(random, random.below(2) == 0 ? Blocks.GLASS : random.below(2) == 0 ? Blocks.OAK_SLAB : Blocks.AIR));
            for (int i = 0; i < 3; i++) {
               BlockPos p = at.offset(random.below(3) - 1, random.below(3) - 1, random.below(3) - 1);
               if (!p.equals(at) && !p.equals(above)) {
                  blocks.put(p, random.below(2) == 0 ? Blocks.CRIMSON_NYLIUM.defaultBlockState() : Blocks.WARPED_NYLIUM.defaultBlockState());
               }
            }
         }
         case "big_dripleaf", "big_dripleaf_stem", "small_dripleaf" -> {
            blocks.put(below, Blocks.CLAY.defaultBlockState());
            if (name.equals("big_dripleaf_stem")) {
               int length = random.below(3);
               for (int i = 1; i <= length; i++) blocks.put(at.above(i), state);
               blocks.put(at.above(length + 1), any(random, Blocks.BIG_DRIPLEAF));
               blocks.put(at.above(length + 2), random.below(2) == 0 ? water : air);
            } else {
               for (int i = 1; i <= 2 + random.below(4); i++) blocks.put(at.above(i), random.below(2) == 0 ? water : air);
            }
            if (name.equals("small_dripleaf") && random.below(4) != 0) {
               var half = net.minecraft.world.level.block.DoublePlantBlock.HALF;
               var lower = net.minecraft.world.level.block.state.properties.DoubleBlockHalf.LOWER;
               var upper = net.minecraft.world.level.block.state.properties.DoubleBlockHalf.UPPER;
               BlockState bottom = state.setValue(half, lower);
               blocks.put(at, bottom);
               blocks.put(above, bottom.setValue(half, upper));
            }
         }
         default -> {
         }
      }
   }

   /** Блоки, что падают сущностью. */
   static final String[] FALLING = {
      "sand", "gravel", "white_concrete_powder", "anvil", "chipped_anvil", "damaged_anvil", "dragon_egg",
      "suspicious_sand", "scaffolding",
   };

   /** Обо что падающее разбивается, в чем вязнет и куда ложится. */
   static final String[] FALL_SUPPORTS = {
      "stone", "dirt", "water", "lava", "torch", "oak_slab", "oak_fence", "oak_stairs", "cobweb", "powder_snow",
      "snow", "short_grass", "tall_grass", "slime_block", "white_bed", "farmland", "redstone_ore", "bubble_column",
      "honey_block", "scaffolding", "hopper", "cactus", "ladder", "glow_lichen", "seagrass", "kelp",
      "soul_sand", "carpet:white_carpet", "chest", "lily_pad",
   };

   /**
    * Падающий блок: настоящий {@code FallingBlockEntity}, тик за тиком, пока не исчезнет. Строка
    * `случай x y z зерно тиков | клетки, заданные поверх окрестности | изменения | тики | высоты`.
    */
   static void runFalling(Path file, int cases) throws IOException {
      OracleWorld.boot();
      List<Block> palette = new ArrayList<>();
      for (String name : FALL_SUPPORTS) palette.add(block(name.substring(name.indexOf(':') + 1)));
      List<Block> falling = new ArrayList<>();
      for (String name : FALLING) falling.add(block(name));
      noDrops();
      MockLevel level = allocate(MockLevel.class);
      level.server = allocate(net.minecraft.server.dedicated.DedicatedServer.class);
      // проверка блоков внутри сущности спрашивает у сервера отладочных подписчиков
      setFinal(net.minecraft.server.MinecraftServer.class, level.server, "debugSubscribers",
            new net.minecraft.util.debug.ServerDebugSubscribers(level.server));
      level.registries = net.minecraft.core.RegistryAccess.fromRegistryOfRegistries(BuiltInRegistries.REGISTRY);
      defaults(level);
      // лава и огонь спрашивают источники урона, приземление бетона и песка рассылает изменение клетки
      setFinal(Level.class, level, "damageSources",
            new net.minecraft.world.damagesource.DamageSources(StructureOracle.registries()));
      var chunks = allocate(net.minecraft.server.level.ServerChunkCache.class);
      var map = allocate(net.minecraft.server.level.ChunkMap.class);
      setFinal(net.minecraft.server.level.ChunkMap.class, map, "entityMap",
            new it.unimi.dsi.fastutil.ints.Int2ObjectOpenHashMap<>());
      setFinal(net.minecraft.server.level.ServerChunkCache.class, chunks, "chunkMap", map);
      setFinal(net.minecraft.server.level.ServerLevel.class, level, "chunkSource", chunks);
      StringBuilder out = new StringBuilder("palette");
      for (Block block : palette) out.append(' ').append(BuiltInRegistries.BLOCK.getKey(block));
      for (Block block : falling) out.append(' ').append(BuiltInRegistries.BLOCK.getKey(block));
      out.append('\n');
      Map<String, Integer> errors = new TreeMap<>();
      for (int n = 0; n < cases; n++) {
         SplitMix random = new SplitMix(n);
         Map<BlockPos, BlockState> start = neighbourhood(random, palette);
         level.blocks = new HashMap<>(start);
         for (var p : BlockPos.betweenClosed(-RADIUS, Y - RADIUS - 1, -RADIUS, RADIUS, Y - RADIUS - 1, RADIUS)) {
            level.blocks.put(p.immutable(), Blocks.STONE.defaultBlockState());
         }
         // падающий стоит где угодно от низа окрестности до высоты, откуда наковальня портится
         BlockPos at = new BlockPos(0, Y - 1 + random.below(random.below(4) == 0 ? 40 : 6), 0);
         Block kind = falling.get(random.below(falling.size()));
         var states = kind.getStateDefinition().getPossibleStates();
         BlockState state = states.get(random.below(states.size()));
         level.blocks.put(at, state);
         if (at.getY() > Y) {
            for (int y = at.getY() - 1; y > Y + RADIUS; y--) level.blocks.remove(new BlockPos(0, y, 0));
         }
         level.queues = setTicks(level, "blockTicks");
         level.fluidQueues = setTicks(level, "fluidTicks");
         level.mockRandom = RandomSource.create(n);
         level.spawned = null;
         Map<BlockPos, BlockState> before = new HashMap<>(level.blocks);
         StringBuilder heights = new StringBuilder();
         int ticks = 0;
         try {
            state.tick(level, at, level.mockRandom);
            var entity = (net.minecraft.world.entity.item.FallingBlockEntity) level.spawned;
            if (entity == null) continue;
            while (!entity.isRemoved() && ticks < 700) {
               // свой генератор на каждый тик: тогда бросок наковальни всегда первый, и серверу не
               // нужно повторять числа, потраченные на звуки и частицы
               setFinal(Entity.class, entity, "random", RandomSource.create(n * 1000L + ticks));
               // как `ServerLevel.tickNonPassenger`
               entity.setOldPosAndRot();
               entity.tick();
               ticks++;
               heights.append(' ').append(entity.getY());
            }
         } catch (RuntimeException e) {
            fail(errors, e);
            continue;
         }
         out.append(n).append(' ').append(at.getX()).append(' ').append(at.getY()).append(' ').append(at.getZ())
            .append(' ').append(n).append(' ').append(ticks).append(" |");
         changes(out, before, start);
         out.append(" |");
         changes(out, level.blocks, before);
         out.append(" |");
         queued(out, level.queues, type -> BuiltInRegistries.BLOCK.getKey(type).toString());
         queued(out, level.fluidQueues, type -> "~" + BuiltInRegistries.FLUID.getKey(type));
         out.append(" |").append(heights).append('\n');
      }
      errors.forEach((what, count) -> System.out.println("не выполнено " + count + ": " + what));
      Files.createDirectories(file.getParent());
      Files.writeString(file, out.toString());
   }

   /** Клетки, где `now` отличается от `before`, по порядку координат. */
   static void changes(StringBuilder out, Map<BlockPos, BlockState> now, Map<BlockPos, BlockState> before) {
      var cells = new java.util.TreeSet<BlockPos>(java.util.Comparator.<BlockPos>comparingInt(BlockPos::getY)
         .thenComparingInt(BlockPos::getZ)
         .thenComparingInt(BlockPos::getX));
      cells.addAll(now.keySet());
      for (BlockPos p : cells) {
         BlockState state = now.get(p);
         if (state == before.getOrDefault(p, Blocks.AIR.defaultBlockState())) continue;
         out.append(' ').append(p.getX()).append(' ').append(p.getY()).append(' ').append(p.getZ())
            .append(' ').append(Block.BLOCK_STATE_REGISTRY.getId(state));
      }
   }

   static Block block(String name) {
      Block block = BuiltInRegistries.BLOCK.getValue(net.minecraft.resources.Identifier.withDefaultNamespace(name));
      if (block == Blocks.AIR) throw new IllegalStateException("нет блока " + name);
      return block;
   }

   static void setFinal(Class<?> owner, Object target, String name, Object value) {
      try {
         Field f = owner.getDeclaredField(name);
         unsafe().putObject(target, unsafe().objectFieldOffset(f), value);
      } catch (NoSuchFieldException e) {
         throw new IllegalStateException(e);
      }
   }

   /** Дает тикающему блоку состояние с тиком, опору и соседей, без которых он почти ничего не делает. */
   static void prepare(SplitMix random, MockLevel level, BlockPos at) {
      BlockState state = level.getBlockState(at);
      Block block = state.getBlock();
      if (!state.isRandomlyTicking()) {
         var ticking = block.getStateDefinition().getPossibleStates().stream().filter(BlockState::isRandomlyTicking).toList();
         state = ticking.get(random.below(ticking.size()));
         level.blocks.put(at, state);
      }
      // Каждый четвертый случай остается со случайной окрестностью.
      if (random.below(4) == 0) return;
      Map<BlockPos, BlockState> blocks = level.blocks;
      BlockPos below = at.below(), above = at.above();
      BlockState air = Blocks.AIR.defaultBlockState();
      String name = BuiltInRegistries.BLOCK.getKey(block).getPath();
      switch (name) {
         case "wheat", "carrots", "potatoes", "beetroots", "torchflower_crop", "pitcher_crop", "pumpkin_stem", "melon_stem" -> {
            blocks.put(below, any(random, Blocks.FARMLAND));
            for (int i = 0; i < 3; i++) {
               BlockPos beside = below.offset(random.below(3) - 1, 0, random.below(3) - 1);
               if (!beside.equals(below)) blocks.put(beside, any(random, random.below(2) == 0 ? Blocks.FARMLAND : Blocks.DIRT));
            }
            for (int i = 0; i < 2; i++) blocks.put(at.relative(Direction.from2DDataValue(random.below(4))), air);
            if (random.below(2) == 0) blocks.put(above, air);
         }
         case "bamboo_sapling", "bamboo", "sweet_berry_bush", "oak_sapling", "mangrove_propagule" -> {
            blocks.put(below, Blocks.GRASS_BLOCK.defaultBlockState());
            blocks.put(above, air);
            if (name.equals("bamboo") && random.below(2) == 0) {
               for (int i = 1; i <= 2 + random.below(3); i++) blocks.put(at.below(i), any(random, block));
            }
         }
         case "sugar_cane" -> {
            blocks.put(below, Blocks.SAND.defaultBlockState());
            blocks.put(below.relative(Direction.from2DDataValue(random.below(4))), Blocks.WATER.defaultBlockState());
            blocks.put(above, air);
         }
         case "cactus" -> {
            blocks.put(below, Blocks.SAND.defaultBlockState());
            for (Direction d : Direction.Plane.HORIZONTAL) {
               blocks.put(at.relative(d), air);
               blocks.put(above.relative(d), air);
            }
            blocks.put(above, air);
            if (random.below(2) == 0) state = state.setValue(net.minecraft.world.level.block.CactusBlock.AGE, random.below(2) == 0 ? 8 : 15);
            blocks.put(at, state);
         }
         case "turtle_egg" -> blocks.put(below, Blocks.SAND.defaultBlockState());
         case "nether_wart" -> blocks.put(below, Blocks.SOUL_SAND.defaultBlockState());
         case "chorus_flower" -> {
            for (Direction d : Direction.Plane.HORIZONTAL) blocks.put(above.relative(d), air);
            blocks.put(above, air);
            blocks.put(above.above(), air);
            int height = random.below(4);
            for (int i = 1; i <= height; i++) blocks.put(at.below(i), Blocks.CHORUS_PLANT.defaultBlockState());
            if (random.below(2) == 0) blocks.put(at.below(height + 1), Blocks.END_STONE.defaultBlockState());
         }
         case "cocoa" -> blocks.put(at.relative(state.getValue(net.minecraft.world.level.block.CocoaBlock.FACING)), Blocks.JUNGLE_LOG.defaultBlockState());
         case "brown_mushroom", "red_mushroom" -> {
            for (int i = 0; i < 6; i++) {
               BlockPos spot = at.offset(random.below(5) - 2, 0, random.below(5) - 2);
               if (spot.equals(at)) continue;
               blocks.put(spot.below(), random.below(2) == 0 ? Blocks.STONE.defaultBlockState() : Blocks.MYCELIUM.defaultBlockState());
               blocks.put(spot, air);
            }
         }
         case "cave_vines", "weeping_vines" -> {
            blocks.put(above, Blocks.STONE.defaultBlockState());
            blocks.put(below, air);
         }
         case "twisting_vines" -> {
            blocks.put(below, Blocks.NETHERRACK.defaultBlockState());
            blocks.put(above, air);
         }
         case "kelp" -> {
            blocks.put(below, Blocks.STONE.defaultBlockState());
            blocks.put(above, Blocks.WATER.defaultBlockState());
         }
         case "vine" -> {
            for (Direction d : Direction.values()) {
               if (d == Direction.DOWN) continue;
               var face = net.minecraft.world.level.block.VineBlock.getPropertyForFace(d);
               if (state.getValue(face) && random.below(3) != 0) blocks.put(at.relative(d), Blocks.STONE.defaultBlockState());
            }
            for (int i = 0; i < 4; i++) {
               BlockPos spot = at.offset(random.below(3) - 1, random.below(3) - 1, random.below(3) - 1);
               if (!spot.equals(at)) blocks.put(spot, random.below(2) == 0 ? air : Blocks.STONE.defaultBlockState());
            }
         }
         case "grass_block", "mycelium" -> {
            for (int i = 0; i < 8; i++) {
               BlockPos spot = at.offset(random.below(3) - 1, random.below(5) - 3, random.below(3) - 1);
               if (spot.equals(at) || spot.equals(above)) continue;
               blocks.put(spot, Blocks.DIRT.defaultBlockState());
               if (random.below(2) == 0 && !spot.above().equals(at)) {
                  blocks.put(spot.above(), random.below(3) == 0 ? any(random, Blocks.SNOW) : air);
               }
            }
            if (random.below(2) == 0) blocks.put(above, air);
         }
         case "closed_eyeblossom", "open_eyeblossom" -> {
            for (int i = 0; i < 4; i++) {
               BlockPos spot = at.offset(random.below(5) - 2, random.below(3) - 1, random.below(5) - 2);
               if (!spot.equals(at)) blocks.put(spot, state);
            }
         }
         case "budding_amethyst" -> {
            for (Direction d : Direction.values()) {
               int roll = random.below(6);
               if (roll < 2) continue;
               BlockState bud = switch (roll) {
                  case 2 -> air;
                  case 3 -> any(random, Blocks.SMALL_AMETHYST_BUD);
                  case 4 -> any(random, Blocks.MEDIUM_AMETHYST_BUD);
                  default -> any(random, Blocks.LARGE_AMETHYST_BUD);
               };
               if (!bud.isAir() && random.below(2) == 0) bud = bud.setValue(net.minecraft.world.level.block.AmethystClusterBlock.FACING, d);
               blocks.put(at.relative(d), bud);
            }
         }
         case "pointed_dripstone", "sulfur_spike" -> {
            var direction = net.minecraft.world.level.block.SpeleothemBlock.TIP_DIRECTION;
            var thickness = net.minecraft.world.level.block.SpeleothemBlock.THICKNESS;
            BlockState tip = block.defaultBlockState().setValue(direction, Direction.DOWN);
            if (random.below(4) == 0) tip = tip.setValue(net.minecraft.world.level.block.SpeleothemBlock.WATERLOGGED, true);
            int length = 1 + random.below(2);
            if (length == 2) {
               blocks.put(at, tip.setValue(thickness, net.minecraft.world.level.block.state.properties.SpeleothemThickness.FRUSTUM));
               blocks.put(below, tip);
            } else {
               blocks.put(at, tip);
            }
            blocks.put(above, name.equals("sulfur_spike") ? Blocks.SULFUR.defaultBlockState() : Blocks.DRIPSTONE_BLOCK.defaultBlockState());
            BlockState[] sources = {Blocks.WATER.defaultBlockState(), Blocks.LAVA.defaultBlockState(), Blocks.MUD.defaultBlockState(), air};
            blocks.put(above.above(), sources[random.below(sources.length)]);
            BlockPos under = at.below(length);
            blocks.put(under, air);
            int gap = 1 + random.below(3);
            for (int i = 1; i < gap; i++) blocks.put(under.below(i), air);
            // помеха на пути капли: пропускают ее только тонкие и несплошные блоки
            if (random.below(3) == 0) {
               Block[] obstacles = {Blocks.GLASS, Blocks.OAK_SLAB, Blocks.OAK_FENCE, Blocks.GLASS_PANE, Blocks.IRON_CHAIN,
                  Blocks.END_ROD, Blocks.TORCH, Blocks.MOSS_CARPET, Blocks.SNOW, Blocks.IRON_BARS, Blocks.LADDER, Blocks.OAK_STAIRS};
               blocks.put(under.below(random.below(gap)), any(random, obstacles[random.below(obstacles.length)]));
            }
            BlockState[] floors = {Blocks.CAULDRON.defaultBlockState(), any(random, Blocks.WATER_CAULDRON), Blocks.STONE.defaultBlockState(), any(random, block)};
            blocks.put(under.below(gap), floors[random.below(floors.length)]);
         }
         default -> {
            if (block instanceof net.minecraft.world.level.block.ChangeOverTimeBlock<?> aging) {
               int own = aging.getAge().ordinal();
               for (BlockPos p : BlockPos.betweenClosed(at.offset(-4, -4, -4), at.offset(4, 4, 4))) {
                  BlockState near = blocks.get(p);
                  if (near != null && near.getBlock() instanceof net.minecraft.world.level.block.ChangeOverTimeBlock<?> other
                        && other.getAge().ordinal() < own && random.below(8) != 0) {
                     blocks.put(p.immutable(), air);
                  }
               }
            }
         }
      }
   }

   static BlockState any(SplitMix random, Block block) {
      var states = block.getStateDefinition().getPossibleStates();
      return states.get(random.below(states.size()));
   }

   /**
    * Зерно случая: в половине случаев такое, чтобы редкое событие блока наступило (иначе сталактиты,
    * медь и грибы почти всегда бездействуют).
    */
   static long luck(SplitMix random, BlockState state, long n) {
      String name = BuiltInRegistries.BLOCK.getKey(state.getBlock()).getPath();
      if (random.below(2) == 0) return n;
      int variant = random.below(2);
      for (long seed = n; ; seed += 1_000_003) {
         RandomSource r = RandomSource.create(seed);
         boolean lucky = switch (name) {
            case "vine" -> r.nextInt(4) == 0;
            case "brown_mushroom", "red_mushroom" -> r.nextInt(25) == 0;
            case "budding_amethyst", "cocoa", "sweet_berry_bush" -> r.nextInt(5) == 0;
            case "nether_wart" -> r.nextInt(10) == 0;
            case "bamboo_sapling", "bamboo" -> r.nextInt(3) == 0;
            case "oak_sapling", "mangrove_propagule" -> r.nextInt(7) == 0;
            case "sulfur_spike" -> r.nextFloat() < 0.011377778F;
            case "pointed_dripstone" -> {
               float drip = r.nextFloat();
               yield variant == 0 ? drip < 0.17578125F : r.nextFloat() < 0.011377778F;
            }
            default -> !(state.getBlock() instanceof net.minecraft.world.level.block.ChangeOverTimeBlock<?>) || r.nextFloat() < 0.05688889F;
         };
         if (lucky) return seed;
      }
   }

   /** Клетка с блоком, у которого есть тик: случайная из окрестности, иначе новый блок в центре. */
   static BlockPos tickedCell(SplitMix random, List<Block> palette, int first, Map<BlockPos, BlockState> blocks) {
      List<Block> ticking = palette.subList(first, palette.size());
      for (int i = 0; i < 40; i++) {
         BlockPos p = new BlockPos(random.below(5) - 2, Y + random.below(5) - 2, random.below(5) - 2);
         BlockState state = blocks.get(p);
         if (state != null && ticking.contains(state.getBlock())) return p;
      }
      Block block = ticking.get(random.below(ticking.size()));
      var states = block.getStateDefinition().getPossibleStates();
      BlockPos center = new BlockPos(0, Y, 0);
      blocks.put(center, states.get(random.below(states.size())));
      return center;
   }

   static void fail(Map<String, Integer> errors, RuntimeException e) {
      // Первопричина сбоя: ваниль заворачивает ошибки обновлений в ReportedException.
      Throwable cause = e;
      while (cause.getCause() != null) {
         cause = cause.getCause();
      }
      var at = java.util.Arrays.stream(cause.getStackTrace()).limit(5).map(StackTraceElement::toString).collect(java.util.stream.Collectors.joining(" < "));
      errors.merge(cause.getClass().getSimpleName() + " " + at, 1, Integer::sum);
   }

   /** Поставленные тики случая и конец строки: сначала блоков по порядку, потом жидкостей с `~`. */
   static void ticks(StringBuilder out, MockLevel level) {
      out.append(" |");
      queued(out, level.queues, type -> BuiltInRegistries.BLOCK.getKey(type).toString());
      queued(out, level.fluidQueues, type -> "~" + BuiltInRegistries.FLUID.getKey(type));
      out.append('\n');
   }

   static <T> void queued(StringBuilder out, List<LevelChunkTicks<T>> queues, java.util.function.Function<T, String> name) {
      queues.stream()
         .flatMap(LevelChunkTicks::getAll)
         .sorted(java.util.Comparator.comparingLong((ScheduledTick<T> t) -> t.subTickOrder()))
         .forEach(t -> out.append(' ').append(t.pos().getX()).append(' ').append(t.pos().getY()).append(' ')
            .append(t.pos().getZ()).append(' ').append(name.apply(t.type())).append(' ').append(t.triggerTick()));
   }

   /** Изменения блоков и поставленные тики случая. */
   static void result(StringBuilder out, MockLevel level, Map<BlockPos, BlockState> before) {
      out.append(" |");
      for (var p : BlockPos.betweenClosed(-RADIUS - 2, Y - RADIUS - 2, -RADIUS - 2, RADIUS + 2, Y + RADIUS + 2, RADIUS + 2)) {
         if (level.getBlockState(p) == before.getOrDefault(p, Blocks.AIR.defaultBlockState())) continue;
         out.append(' ').append(p.getX()).append(' ').append(p.getY()).append(' ').append(p.getZ())
            .append(' ').append(Block.BLOCK_STATE_REGISTRY.getId(level.getBlockState(p)));
      }
      ticks(out, level);
   }

   /** Случайная окрестность 5x5x5: снизу в основном камень, сверху в основном воздух. */
   static Map<BlockPos, BlockState> neighbourhood(SplitMix random, List<Block> palette) {
      Map<BlockPos, BlockState> blocks = new HashMap<>();
      for (int y = -RADIUS; y <= RADIUS; y++) {
         for (int z = -RADIUS; z <= RADIUS; z++) {
            for (int x = -RADIUS; x <= RADIUS; x++) {
               int roll = random.below(100);
               BlockState state;
               if (y < 0 && roll < 45) {
                  state = Blocks.STONE.defaultBlockState();
               } else if (y >= 0 && roll < 60) {
                  continue;
               } else {
                  Block block = palette.get(random.below(palette.size()));
                  var states = block.getStateDefinition().getPossibleStates();
                  state = states.get(random.below(states.size()));
                  if (block == Blocks.WATER) state = block.defaultBlockState();
               }
               blocks.put(new BlockPos(x, Y + y, z), state);
            }
         }
      }
      return blocks;
   }

   @SuppressWarnings("unchecked")
   static <T> T allocate(Class<T> type) {
      try {
         return (T) unsafe().allocateInstance(type);
      } catch (InstantiationException e) {
         throw new IllegalStateException(e);
      }
   }

   static void setField(Entity entity, String name, Object value) {
      try {
         Field f = Entity.class.getDeclaredField(name);
         f.setAccessible(true);
         f.set(entity, value);
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
   }
}
