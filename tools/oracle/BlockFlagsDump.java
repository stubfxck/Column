import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.world.level.EmptyBlockGetter;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.SupportType;
import net.minecraft.world.level.material.Fluids;

/** Выписывает свойства каждого состояния блока, которые считает код ванили (флаги для движка). */
final class BlockFlagsDump {
   /**
    * Биты: 0 воздух, 1 блокирует движение, 2 есть жидкость, 3 solid, 4 заменяемый, 5 окклюзия,
    * 6 вода, 7 лава, 8 источник, 9 прочная грань сверху, 10 прочная грань снизу, 11 solidRender,
    * 12 полная коллизия, 13 блок-сущность, 14 у коллизии непустая верхняя грань; биты 16..19 свечение;
    * 20..23 опорная грань (север, юг, запад, восток), 24 жидкость полная (`isFull`);
    * 25..30 полная грань опорной формы или коллизии (вниз, вверх, север, юг, запад, восток; `isFaceFull`),
    * 31 полная верхняя грань коллизии, 32 и 33 опорная грань по центру сверху и снизу (`SupportType.CENTER`),
    * 34..39 окклюзионная форма грани занимает весь блок (вниз, вверх, север, юг, запад, восток),
    * 40..44 нижняя грань коллизии закрывает тестовую форму стены (`WallBlock.isCovered`): столб, север, восток, юг, запад,
    * 45 на этом блоке может гореть огонь (`FireBlock.canBurn`), 46 опорная верхняя грань по краям
    * (`SupportType.RIGID`), 47..51 номер инструмента нотного блока, 52 инструмент слышен сверху,
    * 53 состояние получает случайные тики, 54 коллизия мешает капле сталактита пройти насквозь.
    */
   /** Грань формы окклюзии как 256 клеток 16x16 (шестнадцатеричная строка); координаты обязаны лежать на сетке 1/16. */
   private static String faceBits(net.minecraft.world.phys.shapes.VoxelShape shape, Direction d) {
      long[] words = new long[4];
      int axis = d.getAxis().ordinal();
      int a = axis == 0 ? 1 : 0;
      int c = axis == 2 ? 1 : 2;
      for (var box : shape.toAabbs()) {
         double[] lo = {box.minX, box.minY, box.minZ};
         double[] hi = {box.maxX, box.maxY, box.maxZ};
         for (double v : new double[]{lo[a], hi[a], lo[c], hi[c]}) {
            if (Math.abs(v * 16 - Math.rint(v * 16)) > 1e-9) throw new IllegalStateException("форма вне сетки 1/16: " + shape);
         }
         int a0 = (int)Math.rint(lo[a] * 16), a1 = (int)Math.rint(hi[a] * 16);
         int c0 = (int)Math.rint(lo[c] * 16), c1 = (int)Math.rint(hi[c] * 16);
         for (int i = a0; i < a1; i++) {
            for (int j = c0; j < c1; j++) {
               int idx = i * 16 + j;
               words[idx >> 6] |= 1L << (idx & 63);
            }
         }
      }
      return String.format("%016x%016x%016x%016x", words[3], words[2], words[1], words[0]);
   }

   private static Object wallField(String name) {
      try {
         var field = net.minecraft.world.level.block.WallBlock.class.getDeclaredField(name);
         field.setAccessible(true);
         return field.get(null);
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
   }

   private static int igniteOdds(java.lang.reflect.Method method, net.minecraft.world.level.block.state.BlockState state) {
      try {
         return (int)method.invoke(net.minecraft.world.level.block.Blocks.FIRE, state);
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
   }

   static void dump(Path file) throws IOException {
      OracleWorld.boot();
      var wallPost = wallField("TEST_SHAPE_POST");
      java.lang.reflect.Method igniteOdds;
      try {
         igniteOdds = net.minecraft.world.level.block.FireBlock.class.getDeclaredMethod("getIgniteOdds", net.minecraft.world.level.block.state.BlockState.class);
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
      igniteOdds.setAccessible(true);
      @SuppressWarnings("unchecked")
      var wallSides = (java.util.Map<Direction, net.minecraft.world.phys.shapes.VoxelShape>) wallField("TEST_SHAPES_WALL");
      StringBuilder sb = new StringBuilder();
      StringBuilder transforms = new StringBuilder();
      StringBuilder lightData = new StringBuilder();
      java.util.LinkedHashMap<String, Integer> lightShapes = new java.util.LinkedHashMap<>();
      for (var state : Block.BLOCK_STATE_REGISTRY) {
         int id = Block.BLOCK_STATE_REGISTRY.getId(state);
         var fluid = state.getFluidState();
         long f = 0;
         if (state.isAir()) f |= 1L;
         if (state.blocksMotion()) f |= 1L << 1;
         if (!fluid.isEmpty()) f |= 1L << 2;
         if (state.isSolid()) f |= 1L << 3;
         if (state.canBeReplaced()) f |= 1L << 4;
         if (state.canOcclude()) f |= 1L << 5;
         if (fluid.getType() == Fluids.WATER || fluid.getType() == Fluids.FLOWING_WATER) f |= 1L << 6;
         if (fluid.getType() == Fluids.LAVA || fluid.getType() == Fluids.FLOWING_LAVA) f |= 1L << 7;
         if (!fluid.isEmpty() && fluid.isSource()) f |= 1L << 8;
         if (state.isFaceSturdy(EmptyBlockGetter.INSTANCE, BlockPos.ZERO, Direction.UP, SupportType.FULL)) f |= 1L << 9;
         if (state.isFaceSturdy(EmptyBlockGetter.INSTANCE, BlockPos.ZERO, Direction.DOWN, SupportType.FULL)) f |= 1L << 10;
         if (state.isSolidRender()) f |= 1L << 11;
         if (state.isCollisionShapeFullBlock(EmptyBlockGetter.INSTANCE, BlockPos.ZERO)) f |= 1L << 12;
         if (state.hasBlockEntity()) f |= 1L << 13;
         if (!state.getCollisionShape(EmptyBlockGetter.INSTANCE, BlockPos.ZERO).getFaceShape(Direction.UP).isEmpty()) f |= 1L << 14;
         if (state.isFaceSturdy(EmptyBlockGetter.INSTANCE, BlockPos.ZERO, Direction.NORTH, SupportType.FULL)) f |= 1L << 20;
         if (state.isFaceSturdy(EmptyBlockGetter.INSTANCE, BlockPos.ZERO, Direction.SOUTH, SupportType.FULL)) f |= 1L << 21;
         if (state.isFaceSturdy(EmptyBlockGetter.INSTANCE, BlockPos.ZERO, Direction.WEST, SupportType.FULL)) f |= 1L << 22;
         if (state.isFaceSturdy(EmptyBlockGetter.INSTANCE, BlockPos.ZERO, Direction.EAST, SupportType.FULL)) f |= 1L << 23;
         if (!fluid.isEmpty() && fluid.isFull()) f |= 1L << 24;
         {
            var support = state.getBlockSupportShape(EmptyBlockGetter.INSTANCE, BlockPos.ZERO);
            var collision = state.getCollisionShape(EmptyBlockGetter.INSTANCE, BlockPos.ZERO);
            Direction[] order = {Direction.DOWN, Direction.UP, Direction.NORTH, Direction.SOUTH, Direction.WEST, Direction.EAST};
            for (int i = 0; i < 6; i++) {
               if (Block.isFaceFull(support, order[i]) || Block.isFaceFull(collision, order[i])) f |= 1L << (25 + i);
            }
         }
         if (Block.isFaceFull(state.getCollisionShape(EmptyBlockGetter.INSTANCE, BlockPos.ZERO), Direction.UP)) f |= 1L << 31;
         f |= (long)state.getLightEmission() << 16;
         if (state.isFaceSturdy(EmptyBlockGetter.INSTANCE, BlockPos.ZERO, Direction.UP, SupportType.CENTER)) f |= 1L << 32;
         if (state.isFaceSturdy(EmptyBlockGetter.INSTANCE, BlockPos.ZERO, Direction.DOWN, SupportType.CENTER)) f |= 1L << 33;
         {
            Direction[] order = {Direction.DOWN, Direction.UP, Direction.NORTH, Direction.SOUTH, Direction.WEST, Direction.EAST};
            for (int i = 0; i < 6; i++) {
               if (Block.isShapeFullBlock(state.getFaceOcclusionShape(order[i]))) f |= 1L << (34 + i);
            }
         }
         if (igniteOdds(igniteOdds, state) > 0) f |= 1L << 45;
         if (state.isFaceSturdy(EmptyBlockGetter.INSTANCE, BlockPos.ZERO, Direction.UP, SupportType.RIGID)) f |= 1L << 46;
         f |= (long) state.instrument().ordinal() << 47;
         if (state.instrument().worksAboveNoteBlock()) f |= 1L << 52;
         if (state.isRandomlyTicking()) f |= 1L << 53;
         if (net.minecraft.world.phys.shapes.Shapes.joinIsNotEmpty(Block.column(4.0, 0.0, 16.0),
               state.getCollisionShape(EmptyBlockGetter.INSTANCE, BlockPos.ZERO), net.minecraft.world.phys.shapes.BooleanOp.AND)) {
            f |= 1L << 54;
         }
         if (state.isRedstoneConductor(EmptyBlockGetter.INSTANCE, BlockPos.ZERO)) f |= 1L << 55;
         {
            var above = state.getCollisionShape(EmptyBlockGetter.INSTANCE, BlockPos.ZERO).getFaceShape(Direction.DOWN);
            var tests = new net.minecraft.world.phys.shapes.VoxelShape[]{(net.minecraft.world.phys.shapes.VoxelShape) wallPost, wallSides.get(Direction.NORTH), wallSides.get(Direction.EAST), wallSides.get(Direction.SOUTH), wallSides.get(Direction.WEST)};
            for (int i = 0; i < 5; i++) {
               if (!net.minecraft.world.phys.shapes.Shapes.joinIsNotEmpty(tests[i], above, net.minecraft.world.phys.shapes.BooleanOp.ONLY_FIRST)) f |= 1L << (40 + i);
            }
         }
         if (state.propagatesSkylightDown()) f |= 1L << 56;
         if (state.ignitedByLava()) f |= 1L << 57;
         if (state.isSuffocating(EmptyBlockGetter.INSTANCE, BlockPos.ZERO)) f |= 1L << 58;
         // реакция на поршень: 0 двигается, 1 ломается, 2 не двигается, 3 только толкается
         f |= switch (state.getPistonPushReaction()) {
            case DESTROY -> 1L;
            case BLOCK -> 2L;
            case PUSH_ONLY -> 3L;
            default -> 0L;
         } << 59;
         if (state.getDestroySpeed(EmptyBlockGetter.INSTANCE, BlockPos.ZERO) == -1.0F) f |= 1L << 62;
         sb.append(String.format("%x%n", f));
         // Свет: затухание и грани окклюзии (в клетках 1/16) для состояний, где форма учитывается.
         {
            lightData.append(state.getLightDampening());
            boolean emptyShape = !state.canOcclude() || !state.useShapeForLightOcclusion();
            for (var d : new Direction[]{Direction.DOWN, Direction.UP, Direction.NORTH, Direction.SOUTH, Direction.WEST, Direction.EAST}) {
               if (emptyShape) {
                  lightData.append(" -1");
                  continue;
               }
               String bits = faceBits(state.getFaceOcclusionShape(d), d);
               lightData.append(' ').append(lightShapes.computeIfAbsent(bits, k -> lightShapes.size()));
            }
            lightData.append('\n');
         }
         // Отражения и повороты состояния: левое-правое, перед-зад, 90, 180, 270 против часовой.
         var ids = new int[]{
            Block.BLOCK_STATE_REGISTRY.getId(state.mirror(net.minecraft.world.level.block.Mirror.LEFT_RIGHT)),
            Block.BLOCK_STATE_REGISTRY.getId(state.mirror(net.minecraft.world.level.block.Mirror.FRONT_BACK)),
            Block.BLOCK_STATE_REGISTRY.getId(state.rotate(net.minecraft.world.level.block.Rotation.CLOCKWISE_90)),
            Block.BLOCK_STATE_REGISTRY.getId(state.rotate(net.minecraft.world.level.block.Rotation.CLOCKWISE_180)),
            Block.BLOCK_STATE_REGISTRY.getId(state.rotate(net.minecraft.world.level.block.Rotation.COUNTERCLOCKWISE_90))
         };
         transforms.append(ids[0]).append(' ').append(ids[1]).append(' ').append(ids[2]).append(' ').append(ids[3]).append(' ').append(ids[4]).append('\n');
      }
      Files.createDirectories(file.getParent());
      Files.writeString(file, sb.toString());
      Files.writeString(file.resolveSibling("state_transforms.txt"), transforms.toString());
      Files.writeString(file.resolveSibling("light_data.txt"), lightData.toString());
      Files.writeString(file.resolveSibling("light_shapes.txt"), String.join("\n", lightShapes.keySet()) + "\n");
      blockEntities(file.resolveSibling("block_entities.txt"));
      blockItems(file.resolveSibling("block_items.txt"));
      pickItems(file.resolveSibling("pick_items.txt"));
      holders(file.resolveSibling("holders.txt"));
      brewing(file.resolveSibling("brewing.txt"));
      effects(file.resolveSibling("effects.txt"));
      lootTables(file.resolveSibling("loot_tables.txt"));
      mining(file.resolveSibling("mining.txt"));
      sounds(file.resolveSibling("sounds.txt"));
      shapes(file.resolveSibling("collision.txt"), (state, pos) -> state.getCollisionShape(EmptyBlockGetter.INSTANCE, pos));
      shapes(file.resolveSibling("outline.txt"), (state, pos) -> state.getShape(EmptyBlockGetter.INSTANCE, pos));
      weathering(file.resolveSibling("weathering.txt"));
      dayCycle(file.resolveSibling("day_cycle.txt"));
      fire(file.resolveSibling("fire.txt"));
      fuel(file.resolveSibling("fuel.txt"));
      EntityOracle.dump(file.resolveSibling("entities.txt"));
   }

   /** Топливо печей: `имя тиков`. Нужны теги датапака, поэтому реестры берутся настоящие. */
   /**
    * Цвета блоков на карте: `цвет цвет_сверху сколько` подряд идущих состояний. Второй цвет берется
    * для верхнего блока колонки: у залитого без твердой верхней грани это цвет жидкости
    * (`MapItem.getCorrectStateForFluidBlock`).
    */
   static void mapColors(Path file) throws IOException {
      OracleWorld.boot();
      var level = net.minecraft.world.level.EmptyBlockGetter.INSTANCE;
      StringBuilder out = new StringBuilder();
      String last = null;
      int run = 0;
      for (var state : Block.BLOCK_STATE_REGISTRY) {
         var fluid = state.getFluidState();
         var top = !fluid.isEmpty() && !state.isFaceSturdy(level, BlockPos.ZERO, Direction.UP) ? fluid.createLegacyBlock() : state;
         String now = state.getMapColor(level, BlockPos.ZERO).id + " " + top.getMapColor(level, BlockPos.ZERO).id;
         if (last != null && !last.equals(now)) {
            out.append(last).append(' ').append(run).append('\n');
            run = 0;
         }
         last = now;
         run++;
      }
      out.append(last).append(' ').append(run).append('\n');
      Files.writeString(file, out.toString());
   }

   static void fuel(Path file) throws IOException {
      var values = net.minecraft.world.level.block.entity.FuelValues.vanillaBurnTimes(
            StructureOracle.registries(), net.minecraft.world.flag.FeatureFlags.DEFAULT_FLAGS);
      StringBuilder out = new StringBuilder();
      var items = net.minecraft.core.registries.BuiltInRegistries.ITEM;
      for (var item : items) {
         int ticks = values.burnDuration(new net.minecraft.world.item.ItemStack(item));
         if (ticks > 0) out.append(items.getKey(item)).append(' ').append(ticks).append('\n');
      }
      Files.writeString(file, out.toString());
   }

   /** Как ломается блок: `имя твердость нужен_инструмент стойкость_к_взрыву`; твердость -1 у неразрушимых. */
   private static void mining(Path file) throws IOException {
      StringBuilder out = new StringBuilder();
      var blocks = net.minecraft.core.registries.BuiltInRegistries.BLOCK;
      for (var block : blocks) {
         var state = block.defaultBlockState();
         float hardness = state.getDestroySpeed(EmptyBlockGetter.INSTANCE, BlockPos.ZERO);
         for (var other : block.getStateDefinition().getPossibleStates()) {
            if (other.getDestroySpeed(EmptyBlockGetter.INSTANCE, BlockPos.ZERO) != hardness || other.requiresCorrectToolForDrops() != state.requiresCorrectToolForDrops()) {
               throw new IllegalStateException("у состояний разная твердость: " + other);
            }
         }
         out.append(blocks.getKey(block)).append(' ').append(hardness).append(' ').append(state.requiresCorrectToolForDrops() ? 1 : 0)
            .append(' ').append(block.getExplosionResistance()).append('\n');
      }
      Files.writeString(file, out.toString());
   }

   /** Звук постановки каждого блока: `имя_блока звук громкость высота`. */
   private static void sounds(Path file) throws IOException {
      StringBuilder out = new StringBuilder();
      var blocks = net.minecraft.core.registries.BuiltInRegistries.BLOCK;
      for (var block : blocks) {
         var type = block.defaultBlockState().getSoundType();
         // порошковый снег ставит только ведро, и звук у него свой
         var place = block == net.minecraft.world.level.block.Blocks.POWDER_SNOW
            ? net.minecraft.sounds.SoundEvents.BUCKET_EMPTY_POWDER_SNOW : type.getPlaceSound();
         out.append(blocks.getKey(block)).append(' ').append(place.location()).append(' ')
            .append(type.getVolume()).append(' ').append(type.getPitch()).append('\n');
      }
      Files.writeString(file, out.toString());
   }

   /** Таблица добычи каждого блока, у которого она есть: `имя_блока таблица`. */
   private static void lootTables(Path file) throws IOException {
      StringBuilder out = new StringBuilder();
      var blocks = net.minecraft.core.registries.BuiltInRegistries.BLOCK;
      for (var block : blocks) {
         block.getLootTable().ifPresent(table -> out.append(blocks.getKey(block)).append(' ').append(table.identifier()).append('\n'));
      }
      Files.writeString(file, out.toString());
   }

   /** Горючесть блоков `block имя воспламенение выгорание` и биомы с быстрым выгоранием `burnout имя`. */
   private static void fire(Path file) throws IOException {
      var fire = net.minecraft.world.level.block.Blocks.FIRE;
      StringBuilder out = new StringBuilder();
      try {
         var ignite = net.minecraft.world.level.block.FireBlock.class.getDeclaredMethod("getIgniteOdds", net.minecraft.world.level.block.state.BlockState.class);
         var burn = net.minecraft.world.level.block.FireBlock.class.getDeclaredMethod("getBurnOdds", net.minecraft.world.level.block.state.BlockState.class);
         ignite.setAccessible(true);
         burn.setAccessible(true);
         for (var block : net.minecraft.core.registries.BuiltInRegistries.BLOCK) {
            // залитое водой не горит, это учитывает сервер
            var state = block.defaultBlockState();
            var wet = net.minecraft.world.level.block.state.properties.BlockStateProperties.WATERLOGGED;
            if (state.hasProperty(wet)) state = state.setValue(wet, false);
            int catches = (int) ignite.invoke(fire, state);
            int burns = (int) burn.invoke(fire, state);
            if (catches > 0 || burns > 0) {
               out.append("block ").append(net.minecraft.core.registries.BuiltInRegistries.BLOCK.getKey(block))
                  .append(' ').append(catches).append(' ').append(burns).append('\n');
            }
         }
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
      var biomes = net.minecraft.data.registries.VanillaRegistries.createLookup()
         .lookupOrThrow(net.minecraft.core.registries.Registries.BIOME);
      biomes.listElements().forEach(biome -> {
         boolean faster = biome.value().getAttributes()
            .applyModifier(net.minecraft.world.attribute.EnvironmentAttributes.INCREASED_FIRE_BURNOUT, false);
         if (faster) out.append("burnout ").append(biome.key().identifier()).append('\n');
      });
      Files.writeString(file, out.toString());
   }

   /** Медь: `блок возраст множитель_шанса следующий`, у самой старой следующего нет (`-`). */
   private static void weathering(Path file) throws IOException {
      var blocks = net.minecraft.core.registries.BuiltInRegistries.BLOCK;
      StringBuilder out = new StringBuilder();
      for (var block : blocks) {
         if (!(block instanceof net.minecraft.world.level.block.ChangeOverTimeBlock<?> aging)) continue;
         String next = aging.getNext(block.defaultBlockState()).map(s -> blocks.getKey(s.getBlock()).toString()).orElse("-");
         out.append(blocks.getKey(block)).append(' ').append(aging.getAge().ordinal()).append(' ')
            .append(aging.getChanceModifier()).append(' ').append(next).append('\n');
      }
      Files.writeString(file, out.toString());
   }

   /**
    * Значения по времени суток из таймлайны дня верхнего мира, строка на каждое изменение:
    * `тик затемнение_неба сердца_не_спят глазоцвет_открыт шанс_яиц_черепахи`.
    */
   private static void dayCycle(Path file) throws IOException {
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
      StringBuilder out = new StringBuilder();
      String last = null;
      for (int t = 0; t < 24000; t++) {
         time[0] = t;
         // новый номер тика сбрасывает кэш выборки
         int tick = t + 1;
         float level = sky.applyTimeBased(net.minecraft.world.attribute.EnvironmentAttributes.SKY_LIGHT_LEVEL.defaultValue(), tick);
         float chance = turtle.applyTimeBased(net.minecraft.world.attribute.EnvironmentAttributes.TURTLE_EGG_HATCH_CHANCE.defaultValue(), tick);
         boolean open = blossom.applyTimeBased(net.minecraft.util.TriState.DEFAULT, tick) == net.minecraft.util.TriState.TRUE;
         String line = level + " " + (creaking.applyTimeBased(false, tick) ? 1 : 0) + " " + (open ? 1 : 0) + " " + chance;
         if (!line.equals(last)) out.append(t).append(' ').append(line).append('\n');
         last = line;
      }
      Files.writeString(file, out.toString());
   }

   /**
    * Коробки формы каждого состояния (коллизии или контура, по которому щелкают) в шестнадцатых долях блока: `x0 y0 z0 x1 y1 z1`, по шесть
    * чисел на коробку. У форм, что сдвигаются по месту (бамбук, натеки, цветы), впереди `@` и
    * наибольший сдвиг по горизонтали, у травы после `/` еще и по высоте; сами коробки записаны без
    * сдвига.
    */
   private static void shapes(Path file, java.util.function.BiFunction<net.minecraft.world.level.block.state.BlockState, BlockPos, net.minecraft.world.phys.shapes.VoxelShape> of) throws IOException {
      StringBuilder out = new StringBuilder();
      for (var state : Block.BLOCK_STATE_REGISTRY) {
         var shape = of.apply(state, BlockPos.ZERO);
         StringBuilder line = new StringBuilder();
         var offset = net.minecraft.world.phys.Vec3.ZERO;
         // не всякий блок со сдвигом двигает свою форму: сравнить с клеткой, где сдвиг другой
         if (state.hasOffsetFunction() && !shape.isEmpty()) {
            var zero = state.getOffset(BlockPos.ZERO);
            int x = 1;
            while (state.getOffset(new BlockPos(x, 0, 0)).x == zero.x) x++;
            if (!of.apply(state, new BlockPos(x, 0, 0)).toAabbs().equals(shape.toAabbs())) {
               // в нулевой клетке сдвиг наибольший по всем осям
               if (zero.y > 0 || zero.x >= 0 || zero.x != zero.z) throw new IllegalStateException("сдвиг " + state);
               offset = zero;
               line.append('@').append((float) -offset.x);
               if (offset.y != 0) line.append('/').append((float) -offset.y);
            }
         }
         for (var box : shape.toAabbs()) {
            for (double v : new double[] {box.minX - offset.x, box.minY - offset.y, box.minZ - offset.z, box.maxX - offset.x,
                  box.maxY - offset.y, box.maxZ - offset.z}) {
               if (line.length() > 0) line.append(' ');
               double sixteenths = v * 16.0;
               line.append(sixteenths == Math.rint(sixteenths) ? Long.toString((long) sixteenths) : Double.toString(sixteenths));
            }
         }
         out.append(line).append('\n');
      }
      Files.writeString(file, out.toString());
   }

   /** Предметы, ставящие блок: `предмет блок`, у настенных еще `настенный_блок направление` крепления. */
   private static void blockItems(Path file) throws IOException {
      var blocks = net.minecraft.core.registries.BuiltInRegistries.BLOCK;
      var items = net.minecraft.core.registries.BuiltInRegistries.ITEM;
      StringBuilder out = new StringBuilder();
      for (var item : items) {
         if (!(item instanceof net.minecraft.world.item.BlockItem block)) continue;
         out.append(items.getKey(item)).append(' ').append(blocks.getKey(block.getBlock()));
         if (item instanceof net.minecraft.world.item.StandingAndWallBlockItem) {
            try {
               var wall = net.minecraft.world.item.StandingAndWallBlockItem.class.getDeclaredField("wallBlock");
               var direction = net.minecraft.world.item.StandingAndWallBlockItem.class.getDeclaredField("attachmentDirection");
               wall.setAccessible(true);
               direction.setAccessible(true);
               out.append(' ').append(blocks.getKey((Block) wall.get(item)));
               out.append(' ').append(((Direction) direction.get(item)).getName());
            } catch (ReflectiveOperationException e) {
               throw new IllegalStateException(e);
            }
         }
         out.append('\n');
      }
      Files.writeString(file, out.toString());
   }

   /** Что берут варочная стойка (`ingredient имя`) и компостер (`compost имя шанс`). */
   private static void holders(Path file) throws IOException {
      var items = net.minecraft.core.registries.BuiltInRegistries.ITEM;
      var brewing = net.minecraft.world.item.alchemy.PotionBrewing.bootstrap(net.minecraft.world.flag.FeatureFlags.DEFAULT_FLAGS);
      StringBuilder out = new StringBuilder();
      for (var item : items) {
         if (brewing.isIngredient(new net.minecraft.world.item.ItemStack(item))) {
            out.append("ingredient ").append(items.getKey(item)).append('\n');
         }
         var compost = net.minecraft.world.level.block.ComposterBlock.COMPOSTABLES;
         if (compost.containsKey(item)) {
            out.append("compost ").append(items.getKey(item)).append(' ').append(compost.getFloat(item)).append('\n');
         }
      }
      Files.writeString(file, out.toString());
   }

   /**
    * Что варит стойка (`PotionBrewing`), в порядке ванили, первый подходящий рецепт выигрывает:
    * `bottle предмет`, `swap из ингредиент в` (меняет предмет), `mix из ингредиент в` (меняет зелье).
    */
   private static void brewing(Path file) throws IOException {
      var brewing = net.minecraft.world.item.alchemy.PotionBrewing.bootstrap(net.minecraft.world.flag.FeatureFlags.DEFAULT_FLAGS);
      StringBuilder out = new StringBuilder();
      for (Object bottle : (java.util.List<?>) member(brewing, "containers")) {
         ((net.minecraft.world.item.crafting.Ingredient) bottle).items()
               .forEach(item -> out.append("bottle ").append(item.getRegisteredName()).append('\n'));
      }
      for (var kind : new String[][] {{"swap", "containerMixes"}, {"mix", "potionMixes"}}) {
         for (Object mix : (java.util.List<?>) member(brewing, kind[1])) {
            var from = (net.minecraft.core.Holder<?>) called(mix, "from");
            var to = (net.minecraft.core.Holder<?>) called(mix, "to");
            ((net.minecraft.world.item.crafting.Ingredient) called(mix, "ingredient")).items()
                  .forEach(item -> out.append(kind[0]).append(' ').append(from.getRegisteredName()).append(' ')
                        .append(item.getRegisteredName()).append(' ').append(to.getRegisteredName()).append('\n'));
         }
      }
      Files.writeString(file, out.toString());
   }

   /** Атрибуты игрока, эффекты с частицами и добавками к атрибутам, эффекты зелий. */
   private static void effects(Path file) throws IOException {
      var attributes = net.minecraft.core.registries.BuiltInRegistries.ATTRIBUTE;
      var player = net.minecraft.world.entity.player.Player.createAttributes().build();
      StringBuilder out = new StringBuilder();
      attributes.listElements().forEach(holder -> {
         if (!player.hasAttribute(holder)) {
            return;
         }
         var attribute = holder.value();
         var range = attribute instanceof net.minecraft.world.entity.ai.attributes.RangedAttribute ranged ? ranged : null;
         out.append("attribute ").append(holder.getRegisteredName()).append(' ').append(player.getBaseValue(holder)).append(' ')
               .append(range == null ? -Double.MAX_VALUE : range.getMinValue()).append(' ')
               .append(range == null ? Double.MAX_VALUE : range.getMaxValue()).append(' ')
               .append(attribute.isClientSyncable() ? 1 : 0).append('\n');
      });
      net.minecraft.core.registries.BuiltInRegistries.MOB_EFFECT.listElements().forEach(holder -> {
         var effect = holder.value();
         var particle = effect.createParticleOptions(new net.minecraft.world.effect.MobEffectInstance(holder, 1, 0));
         String kind = net.minecraft.core.registries.BuiltInRegistries.PARTICLE_TYPE.getKey(particle.getType()).toString();
         boolean colored = particle instanceof net.minecraft.core.particles.ColorParticleOption;
         out.append("effect ").append(holder.getRegisteredName()).append(' ').append(kind).append(' ')
               .append(colored ? Integer.toString(effect.getColor()) : "-").append('\n');
         effect.createModifiers(0, (attribute, modifier) -> out.append("modifier ").append(holder.getRegisteredName()).append(' ')
               .append(attribute.getRegisteredName()).append(' ').append(modifier.amount()).append(' ')
               .append(modifier.operation().id()).append(' ').append(modifier.id()).append('\n'));
      });
      net.minecraft.core.registries.BuiltInRegistries.POTION.listElements().forEach(holder -> {
         for (var effect : holder.value().getEffects()) {
            out.append("potion ").append(holder.getRegisteredName()).append(' ').append(effect.getEffect().getRegisteredName())
                  .append(' ').append(effect.getDuration()).append(' ').append(effect.getAmplifier()).append(' ')
                  .append(effect.isAmbient() ? 1 : 0).append(' ').append(effect.isVisible() ? 1 : 0).append(' ')
                  .append(effect.showIcon() ? 1 : 0).append('\n');
         }
      });
      Files.writeString(file, out.toString());
   }

   private static Object member(Object owner, String name) {
      try {
         var field = owner.getClass().getDeclaredField(name);
         field.setAccessible(true);
         return field.get(owner);
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
   }

   private static Object called(Object owner, String name) {
      try {
         var method = owner.getClass().getDeclaredMethod(name);
         method.setAccessible(true);
         return method.invoke(owner);
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
   }

   /**
    * Что берет колесико мыши (`getCloneItemStack`): строки `первое_состояние последнее предмет`.
    * Уровень пустой: блок-сущности ваниль читает только ради узоров и данных.
    */
   private static void pickItems(Path file) throws IOException {
      var items = net.minecraft.core.registries.BuiltInRegistries.ITEM;
      var registries = StructureOracle.registries();
      var level = (net.minecraft.world.level.LevelReader) java.lang.reflect.Proxy.newProxyInstance(
            net.minecraft.world.level.LevelReader.class.getClassLoader(),
            new Class<?>[]{net.minecraft.world.level.LevelReader.class},
            (proxy, method, args) -> method.getName().equals("registryAccess") ? registries : null);
      StringBuilder out = new StringBuilder();
      String last = null;
      int first = 0;
      int count = Block.BLOCK_STATE_REGISTRY.size();
      for (int id = 0; id <= count; id++) {
         String name = null;
         if (id < count) {
            var stack = Block.BLOCK_STATE_REGISTRY.byId(id).getCloneItemStack(level, BlockPos.ZERO, false);
            if (!stack.isEmpty()) name = items.getKey(stack.getItem()).toString();
         }
         if (!java.util.Objects.equals(name, last)) {
            if (last != null) out.append(first).append(' ').append(id - 1).append(' ').append(last).append('\n');
            first = id;
            last = name;
         }
      }
      Files.writeString(file, out.toString());
   }

   /** Блоки с блок-сущностью и номер ее типа в реестре: строки `имя номер`. */
   private static void blockEntities(Path file) throws IOException {
      var types = net.minecraft.core.registries.BuiltInRegistries.BLOCK_ENTITY_TYPE;
      StringBuilder out = new StringBuilder();
      for (var block : net.minecraft.core.registries.BuiltInRegistries.BLOCK) {
         for (var type : types) {
            if (type.isValid(block.defaultBlockState())) {
               out.append(net.minecraft.core.registries.BuiltInRegistries.BLOCK.getKey(block)).append(' ').append(types.getId(type)).append('\n');
               break;
            }
         }
      }
      Files.writeString(file, out.toString());
   }
}
