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
    * 12 коллизия — полный блок, 13 блок-сущность; биты 16..19 — свечение.
    */
   static void dump(Path file) throws IOException {
      OracleWorld.boot();
      StringBuilder sb = new StringBuilder();
      for (var state : Block.BLOCK_STATE_REGISTRY) {
         int id = Block.BLOCK_STATE_REGISTRY.getId(state);
         var fluid = state.getFluidState();
         int f = 0;
         if (state.isAir()) f |= 1;
         if (state.blocksMotion()) f |= 1 << 1;
         if (!fluid.isEmpty()) f |= 1 << 2;
         if (state.isSolid()) f |= 1 << 3;
         if (state.canBeReplaced()) f |= 1 << 4;
         if (state.canOcclude()) f |= 1 << 5;
         if (fluid.getType() == Fluids.WATER || fluid.getType() == Fluids.FLOWING_WATER) f |= 1 << 6;
         if (fluid.getType() == Fluids.LAVA || fluid.getType() == Fluids.FLOWING_LAVA) f |= 1 << 7;
         if (!fluid.isEmpty() && fluid.isSource()) f |= 1 << 8;
         if (state.isFaceSturdy(EmptyBlockGetter.INSTANCE, BlockPos.ZERO, Direction.UP, SupportType.FULL)) f |= 1 << 9;
         if (state.isFaceSturdy(EmptyBlockGetter.INSTANCE, BlockPos.ZERO, Direction.DOWN, SupportType.FULL)) f |= 1 << 10;
         if (state.isSolidRender()) f |= 1 << 11;
         if (state.isCollisionShapeFullBlock(EmptyBlockGetter.INSTANCE, BlockPos.ZERO)) f |= 1 << 12;
         if (state.hasBlockEntity()) f |= 1 << 13;
         f |= state.getLightEmission() << 16;
         sb.append(String.format("%x%n", f));
      }
      Files.createDirectories(file.getParent());
      Files.writeString(file, sb.toString());
   }
}
