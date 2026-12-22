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
import net.minecraft.world.item.context.BlockPlaceContext;
import net.minecraft.world.level.ChunkPos;
import net.minecraft.world.level.GameType;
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

/**
 * Эталон правой кнопки: настоящий {@code BlockItem.place} ванили на подменном мире из случайной
 * окрестности. Строки `случай предмет x y z грань hx hy hz yaw pitch присед | x y z состояние ... |
 * x y z блок задержка ...`: изменения и поставленные тики в порядке постановки; окрестность обе
 * стороны строят по номеру случая одним генератором. В режиме тиков вместо щелчка тикает один блок
 * окрестности, строка начинается с `случай x y z`.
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
      "fire_coral", "oak_leaves", "cherry_leaves",
   };

   /** Место первого блока с тиком в палитре. */
   static final int FIRST_TICKING = 13;

   /** Предметы, поведение которых сервер пока не повторяет. */
   static final java.util.Set<String> SKIPPED = java.util.Set.of(
      // редстоун и соединения рельсов при установке
      "redstone", "repeater", "comparator", "rail", "powered_rail", "detector_rail", "activator_rail",
      // леса, вода под ногами и блоки только для операторов
      "scaffolding", "lily_pad", "frogspawn", "command_block", "chain_command_block",
      "repeating_command_block", "structure_block", "jigsaw", "test_block", "test_instance_block", "light",
      // впитывание воды при установке
      "sponge", "wet_sponge");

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

   /** Мир подменный: блоки и очереди тиков, без чанков и сущностей. Создается без конструктора. */
   static final class MockLevel extends net.minecraft.server.level.ServerLevel {
      Map<BlockPos, BlockState> blocks;
      RandomSource mockRandom;
      List<LevelChunkTicks<Block>> queues;

      private MockLevel() {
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
         state.onPlace(this, pos, old, (flags & 64) != 0);
         if ((flags & 16) == 0 && limit > 0) {
            int neighbour = flags & -34;
            old.updateIndirectNeighbourShapes(this, pos, neighbour, limit - 1);
            state.updateNeighbourShapes(this, pos, neighbour, limit - 1);
            state.updateIndirectNeighbourShapes(this, pos, neighbour, limit - 1);
         }
         return true;
      }

      @Override
      public void neighborShapeChanged(Direction direction, BlockPos pos, BlockPos neighbourPos, BlockState neighbourState, int flags, int limit) {
         NeighborUpdater.executeShapeUpdate(this, direction, pos, neighbourPos, neighbourState, flags, limit);
      }

      @Override
      public void updateNeighborsAt(BlockPos pos, Block block) {
      }

      @Override
      public void updateNeighborsAt(BlockPos pos, Block block, net.minecraft.world.level.redstone.Orientation orientation) {
      }

      @Override
      public void updateNeighbourForOutputSignal(BlockPos pos, Block block) {
      }

      @Override
      public void neighborChanged(BlockPos pos, Block block, net.minecraft.world.level.redstone.Orientation orientation) {
      }

      @Override
      public boolean destroyBlock(BlockPos pos, boolean drop, Entity breaker, int limit) {
         FluidState fluid = getFluidState(pos);
         return setBlock(pos, fluid.createLegacyBlock(), 3, limit);
      }

      @Override
      public BlockEntity getBlockEntity(BlockPos pos) {
         return null;
      }

      @Override
      public net.minecraft.world.flag.FeatureFlagSet enabledFeatures() {
         return net.minecraft.world.flag.FeatureFlags.DEFAULT_FLAGS;
      }

      @Override
      public int getMinY() {
         return -64;
      }

      @Override
      public int getHeight() {
         return 384;
      }

      @Override
      public RandomSource getRandom() {
         return mockRandom;
      }

      @Override
      public WorldBorder getWorldBorder() {
         return new WorldBorder();
      }

      // Тики блоков копятся в очередях, задержка отсчитывается от нуля; жидкости не тикают.
      @Override
      public long getGameTime() {
         return 0;
      }

      // Сорвавшийся сталактит становится сущностью, ее здесь нет.
      @Override
      public int getNextEntityId() {
         return 1;
      }

      @Override
      public boolean addFreshEntity(Entity entity) {
         return true;
      }

      @Override
      public void scheduleTick(BlockPos pos, Fluid fluid, int delay) {
      }

      @Override
      public void scheduleTick(BlockPos pos, Fluid fluid, int delay, net.minecraft.world.ticks.TickPriority priority) {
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
         return 15;
      }

      @Override
      public boolean canSeeSky(BlockPos pos) {
         return true;
      }

      @Override
      public void playSound(Entity except, BlockPos pos, SoundEvent sound, SoundSource source, float volume, float pitch) {
      }

      @Override
      public void levelEvent(Entity source, int type, BlockPos pos, int data) {
      }

      @Override
      public void gameEvent(net.minecraft.core.Holder<net.minecraft.world.level.gameevent.GameEvent> event, Vec3 position,
            net.minecraft.world.level.gameevent.GameEvent.Context context) {
      }

      @Override
      public boolean hasNeighborSignal(BlockPos pos) {
         return false;
      }

      // События блоков (поршни) и узоры призыва (иссушитель, големы) мир не трогают.
      @Override
      public void blockEvent(BlockPos pos, Block block, int b0, int b1) {
      }

      @Override
      public boolean hasChunk(int chunkX, int chunkZ) {
         return true;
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
      LevelTicks<T> ticks = new LevelTicks<>(pos -> true);
      List<LevelChunkTicks<T>> queues = new ArrayList<>();
      for (int cx = -1; cx <= 0; cx++) {
         for (int cz = -1; cz <= 0; cz++) {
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
         setTicks(level, "fluidTicks");
         if (ticking) {
            BlockPos at = tickedCell(random, palette, level.blocks);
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
      }
      errors.forEach((what, count) -> System.out.println("не выполнено " + count + ": " + what));
      Files.createDirectories(file.getParent());
      Files.writeString(file, out.toString());
   }

   /** Клетка с блоком, у которого есть тик: случайная из окрестности, иначе новый блок в центре. */
   static BlockPos tickedCell(SplitMix random, List<Block> palette, Map<BlockPos, BlockState> blocks) {
      List<Block> ticking = palette.subList(FIRST_TICKING, palette.size());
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

   /** Изменения блоков и поставленные тики случая. */
   static void result(StringBuilder out, MockLevel level, Map<BlockPos, BlockState> before) {
      out.append(" |");
      for (var p : BlockPos.betweenClosed(-RADIUS - 2, Y - RADIUS - 2, -RADIUS - 2, RADIUS + 2, Y + RADIUS + 2, RADIUS + 2)) {
         if (level.getBlockState(p) == before.getOrDefault(p, Blocks.AIR.defaultBlockState())) continue;
         out.append(' ').append(p.getX()).append(' ').append(p.getY()).append(' ').append(p.getZ())
            .append(' ').append(Block.BLOCK_STATE_REGISTRY.getId(level.getBlockState(p)));
      }
      out.append(" |");
      level.queues.stream()
         .flatMap(LevelChunkTicks::getAll)
         .sorted(java.util.Comparator.comparingLong((ScheduledTick<Block> t) -> t.subTickOrder()))
         .forEach(t -> out.append(' ').append(t.pos().getX()).append(' ').append(t.pos().getY()).append(' ')
            .append(t.pos().getZ()).append(' ').append(BuiltInRegistries.BLOCK.getKey(t.type())).append(' ')
            .append(t.triggerTick()));
      out.append('\n');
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
