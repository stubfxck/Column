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
    * 12 коллизия — полный блок, 13 блок-сущность, 14 у коллизии непустая верхняя грань; биты 16..19 — свечение;
    * 20..23 — опорная грань север, юг, запад, восток, 24 жидкость полная (`isFull`);
    * 25..30 — полная грань опорной формы или коллизии вниз, вверх, север, юг, запад, восток (`isFaceFull`),
    * 31 — полная верхняя грань коллизии, 32 и 33 — опорная грань по центру сверху и снизу (`SupportType.CENTER`),
    * 34..39 — окклюзионная форма грани — полный блок (вниз, вверх, север, юг, запад, восток),
    * 40..44 — нижняя грань коллизии закрывает тестовую форму стены (`WallBlock.isCovered`): столб, север, восток, юг, запад.
    */
   private static Object wallField(String name) {
      try {
         var field = net.minecraft.world.level.block.WallBlock.class.getDeclaredField(name);
         field.setAccessible(true);
         return field.get(null);
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
   }

   static void dump(Path file) throws IOException {
      OracleWorld.boot();
      var wallPost = wallField("TEST_SHAPE_POST");
      @SuppressWarnings("unchecked")
      var wallSides = (java.util.Map<Direction, net.minecraft.world.phys.shapes.VoxelShape>) wallField("TEST_SHAPES_WALL");
      StringBuilder sb = new StringBuilder();
      StringBuilder transforms = new StringBuilder();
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
         {
            var above = state.getCollisionShape(EmptyBlockGetter.INSTANCE, BlockPos.ZERO).getFaceShape(Direction.DOWN);
            var tests = new net.minecraft.world.phys.shapes.VoxelShape[]{(net.minecraft.world.phys.shapes.VoxelShape) wallPost, wallSides.get(Direction.NORTH), wallSides.get(Direction.EAST), wallSides.get(Direction.SOUTH), wallSides.get(Direction.WEST)};
            for (int i = 0; i < 5; i++) {
               if (!net.minecraft.world.phys.shapes.Shapes.joinIsNotEmpty(tests[i], above, net.minecraft.world.phys.shapes.BooleanOp.ONLY_FIRST)) f |= 1L << (40 + i);
            }
         }
         sb.append(String.format("%x%n", f));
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
   }
}
