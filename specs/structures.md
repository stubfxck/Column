# Структуры

Код: `crates/column-worldgen/src/structure/`. Эталон: `tools/oracle/StructureOracle.java` (реестры мира грузятся из ванильного пака вместе с тегами, как на сервере), `tests/golden/structures.txt`, тест `tests/structures.rs`.

## Размещение (`structure/placement.rs`)

- Набор (`structure_set`) попадает в игру, если хоть у одной его структуры есть биом из источника биомов (`hasBiomesForStructureSet`). Биомы структур — теги `tags/worldgen/biome` (`DataDir::biome_tag`), в Overworld нет наборов Нижнего мира и Края.
- `random_spread`: ячейка `floorDiv(x, spacing)`; `WorldgenRandom(Legacy(0)).setLargeFeatureWithSalt(seed, gridX, gridZ, salt)`; `limit = spacing - separation`; смещение `nextInt(limit)` по x и по z, у `triangular` — `(nextInt + nextInt) / 2`.
- Снижение частоты (`frequency < 1`): `default` вызывает `setLargeFeatureWithSalt(seed, salt, x, z)` — в ванили порядок аргументов именно такой (соль попадает на место x), `nextFloat() < frequency`; `legacy_type_1` (разведчики): `setSeed((cx ^ cz << 4) ^ seed)` с `cx = x >> 4`, `nextInt()` один раз, затем `nextInt((int)(1 / frequency)) == 0`; `legacy_type_2`: соль 10387320 вместо заданной, `nextFloat()`; `legacy_type_3`: `setLargeFeatureSeed`, `nextDouble() < frequency`.
- `exclusion_zone`: в квадрате `±chunk_count` не должно быть структурного чанка другого набора.
- `concentric_rings` (крепости): `Random(levelSeed)`; угол `nextDouble() * 2π`; на каждое из `count` колец дистанция `4d + d·круг·6 + (nextDouble − 0.5)·2.5d`, начальная точка округляется `Math.round` (`floor(x + 0.5)`), для поиска биома берётся `fork()`; затем `findBiomeHorizontal(blockX = x·16+8, y = 0, radius 112, шаг 1)` без «ближайшего»: перебирается весь квадрат ±28 квартов (z снаружи, x внутри), подходящие ячейки выбираются резервуарно `nextInt(found + 1) == 0`; нет подходящего — точка остаётся начальной. Угол растёт на `2π / spread`, после круга `spread += 2·spread/(круг+1)`, не более `count − i`, плюс случайный сдвиг угла.

## Старты (`structure/generate.rs`)

Эталон: `tests/golden/structure_starts.txt` (настоящий `createStructures` вокруг начала координат + прямой `Structure.generate` по сетке; хэш частей = bbox, ориентация, глубина, тип).

- `Structure.generate`: `findGenerationPoint` (случайные числа тратятся до проверки биома) → биом в `getNoiseBiome` по кварту точки заглушки → части → старт валиден, если части есть. Рамка старта — объединение частей.
- Высоты без чанка: `NoiseChunk::column_height` / `base_column` (порт `iterateNoiseColumn`, без Beardifier). `first_occupied_height = base_height - 1`.
- Части на шаблонах (`PieceData::Template`): рамка = `Template::bounding_box_with(position, rotation, pivot, mirror)`, ориентация север; сами блоки ставятся позже, на стадии FEATURES.
- Igloo: `(minX, 90, minZ)`, поворот, `nextDouble() < 0.5` → глубина `nextInt(8)+4`, нижняя часть на `depth*3`, средние `i*3`, верхняя.
- Shipwreck: шаблон из списка (береговой/океанский), `pivot (4,0,15)`; если шаблон больше 32 по x/y, высота выбирается сразу в старте.
- Ocean ruin: `nextFloat() <= large_probability`; тёплые — один шаблон, холодные — три слоя (brick/cracked/mossy) с целостностью 0.8/0.7/0.5 (0.9 у больших); кластер — 8 позиций вокруг, `nextInt(size)` без повторов, пересечение с родителем отбрасывается.
- Ruined portal: выбор настройки по весам (`nextFloat` минус доля веса), воздушный карман, шаблон (5 % гигантский), поворот, зеркало, `findSuitableY`: стартовая высота по типу размещения и спуск, пока на трёх из четырёх углов не окажется твёрдый блок `getBaseColumn`. Вариант `in_nether` пока не поддержан.
