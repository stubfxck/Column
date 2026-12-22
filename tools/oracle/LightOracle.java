import java.util.function.BiConsumer;
import net.minecraft.core.BlockPos;
import net.minecraft.core.SectionPos;
import net.minecraft.world.level.BlockGetter;
import net.minecraft.world.level.ChunkPos;
import net.minecraft.world.level.LightLayer;
import net.minecraft.world.level.block.entity.BlockEntity;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.chunk.LightChunk;
import net.minecraft.world.level.chunk.LightChunkGetter;
import net.minecraft.world.level.lighting.LevelLightEngine;
import net.minecraft.world.level.material.FluidState;

/**
 * Настоящий движок света ванили на области 3×3 чанков после декорирования центрального.
 * Порядок вызовов как в стадиях INITIALIZE_LIGHT и LIGHT: источники и непустые секции каждого
 * чанка, затем распространение; значения читаются из центрального чанка (секции от -1 до 20).
 */
final class LightOracle {
   private LightOracle() {
   }

   static void run(OracleWorld w, FeatureOracle.Region region, int cx, int cz, String head, BiConsumer<String, long[]> emit) {
      int minY = w.ns.minY();
      int height = w.ns.height();
      var getter = new LightChunkGetter() {
         @Override
         public LightChunk getChunkForLighting(int x, int z) {
            return region.chunks.get(FeatureOracle.Region.key(x, z));
         }

         @Override
         public BlockGetter getLevel() {
            return new BlockGetter() {
               @Override
               public BlockEntity getBlockEntity(BlockPos pos) {
                  return null;
               }

               @Override
               public BlockState getBlockState(BlockPos pos) {
                  return net.minecraft.world.level.block.Blocks.AIR.defaultBlockState();
               }

               @Override
               public FluidState getFluidState(BlockPos pos) {
                  return net.minecraft.world.level.material.Fluids.EMPTY.defaultFluidState();
               }

               @Override
               public int getHeight() {
                  return height;
               }

               @Override
               public int getMinY() {
                  return minY;
               }
            };
         }
      };
      var engine = new LevelLightEngine(getter, true, true);
      for (int dz = -1; dz <= 1; dz++) {
         for (int dx = -1; dx <= 1; dx++) {
            var chunk = region.chunk(cx + dx, cz + dz);
            var pos = chunk.getPos();
            chunk.initializeLightSources();
            var sections = chunk.getSections();
            for (int i = 0; i < chunk.getSectionsCount(); i++) {
               if (!sections[i].hasOnlyAir()) engine.updateSectionStatus(SectionPos.of(pos, chunk.getSectionYFromSectionIndex(i)), false);
            }
            engine.setLightEnabled(pos, false);
            engine.retainData(pos, false);
         }
      }
      for (int dz = -1; dz <= 1; dz++) {
         for (int dx = -1; dx <= 1; dx++) {
            engine.propagateLightSources(new ChunkPos(cx + dx, cz + dz));
         }
      }
      engine.runLightUpdates();
      int minSection = (minY >> 4) - 1;
      int count = height / 16 + 2;
      long[] hashes = new long[count * 2];
      int n = 0;
      for (var layer : new LightLayer[]{LightLayer.SKY, LightLayer.BLOCK}) {
         var listener = engine.getLayerListener(layer);
         for (int s = 0; s < count; s++) {
            long h = 0;
            int baseY = (minSection + s) * 16;
            for (int y = 0; y < 16; y++) {
               for (int z = 0; z < 16; z++) {
                  for (int x = 0; x < 16; x++) {
                     h = h * 31 + listener.getLightValue(new BlockPos(cx * 16 + x, baseY + y, cz * 16 + z));
                  }
               }
            }
            hashes[n++] = h;
         }
      }
      emit.accept(head, hashes);
   }
}
