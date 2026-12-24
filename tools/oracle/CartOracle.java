import java.io.IOException;
import java.lang.reflect.Field;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HashMap;
import java.util.HashSet;
import java.util.Set;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.EntitySpawnReason;
import net.minecraft.world.entity.EntityTypes;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.BlockStateProperties;
import net.minecraft.world.level.block.state.properties.RailShape;
import net.minecraft.world.phys.Vec3;

/**
 * Ход вагонетки: настоящий {@code AbstractMinecart.tick} на случайных путях. Строки
 * `case номер седок x y z vx vy vz`, `block x y z состояние` и `tick x y z vx vy vz курс рельсы`,
 * числа с плавающей точкой пишутся битами.
 */
final class CartOracle {
   private CartOracle() {
   }

   private static final Direction[] SIDES = {Direction.NORTH, Direction.EAST, Direction.SOUTH, Direction.WEST};

   static void run(Path file, int cases) throws IOException {
      OracleWorld.boot();
      ClickOracle.MockLevel level = ClickOracle.allocate(ClickOracle.MockLevel.class);
      ClickOracle.defaults(level);
      level.server = ClickOracle.allocate(net.minecraft.server.dedicated.DedicatedServer.class);
      ClickOracle.setFinal(net.minecraft.server.MinecraftServer.class, level.server, "debugSubscribers",
            new net.minecraft.util.debug.ServerDebugSubscribers(level.server));
      level.registries = (net.minecraft.core.RegistryAccess) StructureOracle.registries();
      // при подборе седока вагонетка спрашивает свою команду
      var board = ClickOracle.allocate(net.minecraft.server.ServerScoreboard.class);
      ClickOracle.setFinal(net.minecraft.world.scores.Scoreboard.class, board, "teamsByPlayer",
            new it.unimi.dsi.fastutil.objects.Object2ObjectOpenHashMap<>());
      ClickOracle.setFinal(net.minecraft.server.MinecraftServer.class, level.server, "scoreboard", board);
      ClickOracle.setFinal(net.minecraft.server.level.ServerLevel.class, level, "server", level.server);
      ClickOracle.setFinal(net.minecraft.world.level.Level.class, level, "damageSources",
            new net.minecraft.world.damagesource.DamageSources(level.registries));
      level.mockRandom = net.minecraft.util.RandomSource.create(1);
      Field passengers;
      try {
         passengers = Entity.class.getDeclaredField("passengers");
      } catch (NoSuchFieldException e) {
         throw new IllegalStateException(e);
      }
      passengers.setAccessible(true);
      StringBuilder out = new StringBuilder();
      for (int n = 0; n < cases; n++) {
         ClickOracle.SplitMix random = new ClickOracle.SplitMix(n);
         level.blocks = new HashMap<>();
         // пол под путями: по нему катаются сошедшие с рельс
         Block[] floors = {Blocks.STONE, Blocks.STONE, Blocks.STONE, Blocks.SOUL_SAND, Blocks.SLIME_BLOCK, Blocks.HONEY_BLOCK};
         BlockState floor = floors[random.below(floors.length)].defaultBlockState();
         for (int x = -24; x <= 24; x++) {
            for (int z = -24; z <= 24; z++) level.blocks.put(new BlockPos(x, 60, z), floor);
         }
         StringBuilder placed = new StringBuilder();
         placed.append("floor ").append(Block.BLOCK_STATE_REGISTRY.getId(floor)).append("\n");
         Direction heading = SIDES[random.below(4)];
         Direction first = heading;
         BlockPos at = new BlockPos(0, 64, 0);
         Set<Long> used = new HashSet<>();
         // блок позади начала: от него активная рельса выталкивает стоящую вагонетку
         if (random.below(3) == 0) put(level, placed, at.relative(heading.getOpposite()), Blocks.STONE.defaultBlockState());
         boolean descending = false;
         RailShape start = null;
         int length = 2 + random.below(14);
         for (int i = 0; i < length; i++) {
            used.add(column(at));
            Direction from = heading.getOpposite();
            RailShape shape;
            BlockPos next;
            boolean straight = true;
            if (descending) {
               shape = ascending(from);
               next = at.relative(heading);
               descending = false;
            } else {
               int kind = random.below(10);
               if (kind < 2) {
                  Direction turned = kind == 0 ? heading.getClockWise() : heading.getCounterClockWise();
                  shape = corner(from, turned);
                  heading = turned;
                  next = at.relative(turned);
                  straight = false;
               } else if (kind == 2 && at.getY() < 68) {
                  shape = ascending(heading);
                  next = at.relative(heading).above();
               } else if (kind == 3 && at.getY() > 62) {
                  shape = heading.getAxis() == Direction.Axis.X ? RailShape.EAST_WEST : RailShape.NORTH_SOUTH;
                  next = at.relative(heading).below();
                  descending = true;
               } else {
                  shape = heading.getAxis() == Direction.Axis.X ? RailShape.EAST_WEST : RailShape.NORTH_SOUTH;
                  next = at.relative(heading);
               }
            }
            Block rail = Blocks.RAIL;
            if (straight) {
               int pick = random.below(10);
               if (pick < 3) rail = Blocks.POWERED_RAIL;
               else if (pick == 3) rail = Blocks.DETECTOR_RAIL;
               else if (pick == 4) rail = Blocks.ACTIVATOR_RAIL;
            }
            BlockState state = rail.defaultBlockState();
            var property = rail == Blocks.RAIL ? BlockStateProperties.RAIL_SHAPE : BlockStateProperties.RAIL_SHAPE_STRAIGHT;
            state = state.setValue(property, shape);
            if (rail != Blocks.RAIL) state = state.setValue(BlockStateProperties.POWERED, random.below(3) != 0);
            if (i == 0) start = shape;
            put(level, placed, at, state);
            if (!level.blocks.containsKey(at.below())) put(level, placed, at.below(), Blocks.STONE.defaultBlockState());
            if (used.contains(column(next))) break;
            at = next;
         }
         // иногда путь упирается в стену или паутину
         int end = random.below(6);
         if (end < 3 && !level.blocks.containsKey(at)) {
            Block stop = end == 0 ? Blocks.COBWEB : end == 1 ? Blocks.POWDER_SNOW : Blocks.STONE;
            put(level, placed, at, stop.defaultBlockState());
            put(level, placed, at.above(), stop.defaultBlockState());
         }

         Entity cart = EntityTypes.MINECART.create(level, EntitySpawnReason.COMMAND);
         double x = 0.5, y = 64.0625 + (start.isSlope() ? 0.5 : 0.0), z = 0.5;
         cart.setPos(x, y, z);
         cart.xo = x;
         cart.yo = y;
         cart.zo = z;
         boolean ridden = random.below(3) == 0;
         if (ridden) {
            Entity rider = EntityTypes.PIG.create(level, EntitySpawnReason.COMMAND);
            // урон от падения подменному миру некому разослать
            rider.setInvulnerable(true);
            try {
               passengers.set(cart, com.google.common.collect.ImmutableList.of(rider));
            } catch (IllegalAccessException e) {
               throw new IllegalStateException(e);
            }
         }
         double[] speeds = {0.0, 0.02, 0.1, 0.3, 0.4, 1.0};
         double speed = speeds[random.below(speeds.length)] * (random.below(5) == 0 ? -1.0 : 1.0);
         Vec3 velocity = new Vec3(first.getStepX() * speed, 0.0, first.getStepZ() * speed);
         cart.setDeltaMovement(velocity);
         out.append("case ").append(n).append(' ').append(ridden ? 1 : 0);
         doubles(out, x, y, z, velocity.x, velocity.y, velocity.z);
         out.append('\n').append(placed);
         for (int tick = 0; tick < 60; tick++) {
            cart.xo = cart.getX();
            cart.yo = cart.getY();
            cart.zo = cart.getZ();
            cart.yRotO = cart.getYRot();
            // без `updateFluidInteraction`: жидкостей на путях нет, а подменному миру нечем отдать чанки
            ((net.minecraft.world.entity.vehicle.minecart.AbstractMinecart) cart).getBehavior().tick();
            Vec3 moved = cart.getDeltaMovement();
            out.append("tick");
            doubles(out, cart.getX(), cart.getY(), cart.getZ(), moved.x, moved.y, moved.z);
            out.append(' ').append(Float.floatToIntBits(cart.getYRot()));
            out.append(' ').append(((net.minecraft.world.entity.vehicle.minecart.AbstractMinecart) cart).isOnRails() ? 1 : 0);
            out.append('\n');
         }
      }
      Files.writeString(file, out.toString());
   }

   private static void doubles(StringBuilder out, double... values) {
      for (double v : values) out.append(' ').append(Double.doubleToLongBits(v));
   }

   private static void put(ClickOracle.MockLevel level, StringBuilder placed, BlockPos pos, BlockState state) {
      level.blocks.put(pos.immutable(), state);
      placed.append("block ").append(pos.getX()).append(' ').append(pos.getY()).append(' ').append(pos.getZ())
            .append(' ').append(Block.BLOCK_STATE_REGISTRY.getId(state)).append('\n');
   }

   private static long column(BlockPos pos) {
      return (long) pos.getX() << 32 ^ (pos.getZ() & 0xffffffffL);
   }

   private static RailShape ascending(Direction towards) {
      return switch (towards) {
         case NORTH -> RailShape.ASCENDING_NORTH;
         case SOUTH -> RailShape.ASCENDING_SOUTH;
         case EAST -> RailShape.ASCENDING_EAST;
         default -> RailShape.ASCENDING_WEST;
      };
   }

   private static RailShape corner(Direction a, Direction b) {
      boolean south = a == Direction.SOUTH || b == Direction.SOUTH;
      boolean east = a == Direction.EAST || b == Direction.EAST;
      if (south) return east ? RailShape.SOUTH_EAST : RailShape.SOUTH_WEST;
      return east ? RailShape.NORTH_EAST : RailShape.NORTH_WEST;
   }
}
