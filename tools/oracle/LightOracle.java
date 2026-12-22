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

   private static long mix(long z) {
      z = (z ^ (z >>> 30)) * 0xBF58476D1CE4E5B9L;
      z = (z ^ (z >>> 27)) * 0x94D049BB133111EBL;
      return z ^ (z >>> 31);
   }

   /** Детерминированный хеш клетки; Rust-сторона (`tests/light.rs`) считает так же. */
   static long cell(long c, long x, long y, long z) {
      return mix(c * 0x9E3779B97F4A7C15L + (x + 1000) * 0xBF58476D1CE4E5B9L + (z + 1000) * 0x94D049BB133111EBL + (y + 100) * 0xD6E8FEB86659FD93L);
   }

   /** Параметры случая: доля случайных состояний под поверхностью и над ней (промилле) и доля пустот. */
   static final int[][] SYN = {{300, 30, 150}, {50, 5, 100}, {600, 100, 250}, {200, 1, 50}, {400, 60, 0}, {100, 200, 300}};

   /**
    * Синтетические области: ступенчатая поверхность, под ней камень, пустоты и случайные состояния
    * со всего реестра (формы, затухание, излучение), над ней воздух с редкими случайными состояниями.
    * Строка: `lightsyn случай : id камня, 52 хеша`.
    */
   static void synthetic(OracleWorld w, BiConsumer<String, long[]> emit) {
      var registry = net.minecraft.world.level.block.Block.BLOCK_STATE_REGISTRY;
      int count = 0;
      for (var ignored : registry) count++;
      var stone = net.minecraft.world.level.block.Blocks.STONE.defaultBlockState();
      int minY = w.ns.minY();
      int height = w.ns.height();
      for (int c = 0; c < SYN.length; c++) {
         var region = new FeatureOracle.Region(w, 0, 0);
         for (int cz = -1; cz <= 1; cz++) {
            for (int cx = -1; cx <= 1; cx++) {
               var chunk = new net.minecraft.world.level.chunk.ProtoChunk(new ChunkPos(cx, cz), net.minecraft.world.level.chunk.UpgradeData.EMPTY, w.heightAccessor, w.factory, null);
               var pos = new BlockPos.MutableBlockPos();
               for (int lz = 0; lz < 16; lz++) {
                  for (int lx = 0; lx < 16; lx++) {
                     int wx = cx * 16 + lx;
                     int wz = cz * 16 + lz;
                     int top = (int)Long.remainderUnsigned(cell(c, wx >> 2, -1, wz >> 2), 90) - 20;
                     for (int y = minY; y < minY + height; y++) {
                        long r = cell(c, wx, y, wz);
                        int roll = (int)Long.remainderUnsigned(r, 1000);
                        net.minecraft.world.level.block.state.BlockState s;
                        if (y <= top) {
                           if (roll < SYN[c][0]) {
                              s = registry.byId((int)Long.remainderUnsigned(mix(r), count));
                           } else if (roll < SYN[c][0] + SYN[c][2]) {
                              continue;
                           } else {
                              s = stone;
                           }
                        } else {
                           if (roll >= SYN[c][1]) continue;
                           s = registry.byId((int)Long.remainderUnsigned(mix(r), count));
                        }
                        chunk.setBlockState(pos.set(wx, y, wz), s, 0);
                     }
                  }
               }
               region.chunks.put(FeatureOracle.Region.key(cx, cz), chunk);
            }
         }
         var out = new long[1 + 52];
         out[0] = registry.getId(stone);
         run(w, region, 0, 0, null, (head, hashes) -> System.arraycopy(hashes, 0, out, 1, hashes.length));
         emit.accept("lightsyn " + c, out);
      }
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
