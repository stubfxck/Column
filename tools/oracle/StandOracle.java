import java.io.IOException;
import java.io.PrintWriter;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HashMap;
import java.util.Optional;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.util.Mth;
import net.minecraft.util.RandomSource;
import net.minecraft.world.entity.EntityTypes;
import net.minecraft.world.level.block.BedBlock;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.RespawnAnchorBlock;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.BedPart;
import net.minecraft.world.phys.Vec3;

/**
 * Где встает игрок у кровати и якоря возрождения (`stand_up.txt`). Окрестность строится из номера
 * случая тем же генератором, что и у теста, поэтому в строке только место (с поворотом головы к
 * блоку, как при пробуждении) или прочерк.
 */
final class StandOracle {
   private static final BlockPos AT = new BlockPos(0, 64, 0);
   private static final String PALETTE =
         "stone stone_slab oak_slab oak_stairs oak_fence oak_fence_gate stone_brick_wall glass_pane iron_bars oak_door iron_door "
         + "oak_trapdoor iron_trapdoor ladder vine scaffolding snow white_carpet dirt_path farmland soul_sand honey_block "
         + "cactus magma_block lava water fire soul_fire campfire soul_campfire lava_cauldron cauldron wither_rose sweet_berry_bush "
         + "powder_snow torch rail chest anvil enchanting_table end_portal_frame brewing_stand hopper lantern iron_chain grindstone "
         + "stonecutter lectern bell cake flower_pot red_bed oak_leaves short_grass bamboo pointed_dripstone azalea big_dripleaf "
         + "cocoa sea_pickle turtle_egg candle end_rod daylight_detector nether_portal end_portal";
   private static final Direction[] FACING = {Direction.NORTH, Direction.SOUTH, Direction.WEST, Direction.EAST};

   static void run(Path file, int cases) throws IOException {
      CraftOracle.boot();
      var level = level();
      Block[] palette = java.util.Arrays.stream(PALETTE.split(" ")).map(StandOracle::block).toArray(Block[]::new);
      int found = 0;
      try (var w = new PrintWriter(Files.newBufferedWriter(file, StandardCharsets.UTF_8))) {
         w.println("blocks " + PALETTE);
         for (int n = 0; n < cases; n++) {
            var random = new ClickOracle.SplitMix(n);
            level.blocks = new HashMap<>();
            for (int y = -3; y <= 2; y++) {
               for (int z = -3; z <= 3; z++) {
                  for (int x = -3; x <= 3; x++) {
                     if (random.below(100) >= (y == -1 ? 85 : 30)) continue;
                     Block block = palette[random.below(palette.length)];
                     var states = block.getStateDefinition().getPossibleStates();
                     level.blocks.put(AT.offset(x, y, z), states.get(random.below(states.size())));
                  }
               }
            }
            Direction facing = FACING[random.below(4)];
            float yaw = random.below(3600) / 10.0F - 180.0F;
            boolean anchor = random.below(4) == 0;
            Optional<Vec3> position;
            if (anchor) {
               level.blocks.put(AT, Blocks.RESPAWN_ANCHOR.defaultBlockState());
               position = RespawnAnchorBlock.findStandUpPosition(EntityTypes.PLAYER, level, AT);
            } else {
               bed(level, AT, facing);
               if (random.below(5) == 0) bed(level, AT.below(), facing);
               position = BedBlock.findStandUpPosition(EntityTypes.PLAYER, level, AT, facing, yaw);
            }
            if (position.isPresent()) found++;
            w.println(position.map(p -> Math.round(p.x * 1024) + " " + Math.round(p.y * 1024) + " " + Math.round(p.z * 1024)
                  + " " + Float.floatToIntBits(lookYaw(p, AT))).orElse("-"));
         }
      }
      System.out.println("мест подъема найдено: " + found + " из " + cases);
   }

   /** `RespawnPosAngle.calculateLookAtYaw`. */
   private static float lookYaw(Vec3 from, BlockPos at) {
      Vec3 d = Vec3.atBottomCenterOf(at).subtract(from).normalize();
      return (float) Mth.wrapDegrees(Mth.atan2(d.z, d.x) * 180.0F / (float) Math.PI - 90.0);
   }

   private static void bed(ClickOracle.MockLevel level, BlockPos head, Direction facing) {
      BlockState state = Blocks.BED.red().defaultBlockState().setValue(BedBlock.FACING, facing);
      level.blocks.put(head, state.setValue(BedBlock.PART, BedPart.HEAD));
      level.blocks.put(head.relative(facing.getOpposite()), state.setValue(BedBlock.PART, BedPart.FOOT));
   }

   private static Block block(String name) {
      var id = net.minecraft.resources.Identifier.withDefaultNamespace(name);
      return net.minecraft.core.registries.BuiltInRegistries.BLOCK.getOptional(id).orElseThrow(() -> new IllegalStateException(name));
   }

   private static ClickOracle.MockLevel level() {
      try {
         var field = sun.misc.Unsafe.class.getDeclaredField("theUnsafe");
         field.setAccessible(true);
         var unsafe = (sun.misc.Unsafe) field.get(null);
         var made = (ClickOracle.MockLevel) unsafe.allocateInstance(ClickOracle.MockLevel.class);
         made.mockRandom = RandomSource.create(1);
         ClickOracle.defaults(made);
         return made;
      } catch (ReflectiveOperationException e) {
         throw new IllegalStateException(e);
      }
   }
}
