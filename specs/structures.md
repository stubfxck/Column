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
- Рамка старта: объединение частей, расширенное на 12 блоков при `terrain_adaptation != none` (`adjustBoundingBox`; у крепостей, деревень, древних городов и т. д.).
- Mineshaft (`structure/mineshaft.rs`): комната, затем рекурсивно коридоры, перекрёстки, лестницы; перекрытие ищется среди уже добавленных частей; у `mesa` старт опускается под уровень моря.
- Stronghold (`structure/stronghold.rs`): `setLargeFeatureSeed(seed + tries)`; таблица весов частей с ограничениями по глубине (библиотека глубже 4, портал глубже 5), после стартовой лестницы навязана пятерная развилка, дальше цикл по очереди открытых ходов. Цикл повторяется, пока не появится комната портала, затем часть опускается ниже уровня моря.
- Jigsaw (`structure/jigsaw.rs`): пул — элементы, размноженные по весу; `fallback`; элементы `single/legacy_single/feature/list/empty`. Выбор и порядок точно как в `JigsawPlacement`: поворот центра, шаблон, якорь `start_jigsaw_name`, центр рамки, `bottomY`, отложенная раскладка внутри допустимого объёма (`max_distance_from_center` минус рамка центра) с очередью по `placement_priority` (по убыванию, внутри — по порядку добавления). Свободный объём — внешний параллелепипед минус занятые рамки (для целых рамок это точный аналог `VoxelShape` с `deflate(0.25)`).
- Пазлы шаблона берутся из палитры, выбранной `Legacy(get_seed(position)).nextInt(палитры)`; порядок — по y, x, z; перемешивание `Util.shuffle`, затем стабильная сортировка по `selection_priority` (больше — раньше). У элемента `feature` один пазл «вниз/юг», имя **`minecraft:bottom`** (не `empty`), сочленение `rollable`, высота рамки нулевая. Отсутствующий в данных шаблон ванили равен пустому (`getOrCreate`).
- Свершённые сверки: все перечисленные выше структуры плюс village_plains/desert/savanna/taiga, pillager_outpost, ancient_city, trail_ruins, trial_chambers (`structure_forced_jigsaw.txt`). Снежная деревня и mesa-шахта пока без выборки в эталоне.
- Отладка пары «старт сверху вниз»: `FORCED_AT=зерно,cx,cz` в оракуле печатает части (`PIECE …`), тест `dump_start` (`DUMP=зерно,cx,cz,id`, `--ignored`) — свои.
- Ocean monument (`monument`): биомы в кубе ±29 вокруг (x+9, уровень моря, z+9) — все океан или река; высота `OCEAN_FLOOR_WG` по центру чанка; одна часть-здание 58×23×58 на `(minX−29, 39, minZ−29)` со случайным горизонтальным направлением. Комнаты (граф, `OceanMonumentPiece`) — внутренность этой части и на старт не влияют; понадобятся при постановке блоков.
- Woodland mansion (`structure/mansion.rs`): `Rotation.getRandom`, самая низкая высота в 5×5 со смещением 7 блоков (знаки зависят от поворота), старт только при y ≥ 60. Сетка 11×11 (коридоры рекурсивно, чистка краёв, комнаты 1×1/1×2/2×2 по перемешанному списку, лестничная комната второго этажа, третий этаж), затем части-шаблоны `woodland_mansion/<имя>` с позициями, поворотами и зеркалами; порядок добавления и расход ГСЧ — как в ванили.

## Борода (`Beardifier`) и ссылки на структуры

Код: `structure/beardifier.rs`, `structure/world.rs`. Сверено с ванилью: 731 чанк вокруг деревень, аванпоста, древнего города, руин троп и камер испытаний, хэши блоков стадии noise совпадают (`tests/beard.rs`, эталон `tests/golden/beard.txt`, `ORACLE_ONLY=beard`, `BEARD_RADIUS`, `BEARD_PER`).

- Ссылки чанка (`createReferences`): старты из квадрата ±8 чанков, чей ограничивающий объём (с `adjustBoundingBox`) пересекает чанк по x и z. Учитываются структуры с `terrain_adaptation` не `none`.
- Для чанка берутся части не дальше 12 блоков от него (`isCloseToChunk`). Часть jigsaw даёт жёсткий вклад только при проекции `rigid` (с `ground_level_delta`), а её соединения внутри квадрата радиуса 12 — вклад `beard` с коэффициентом 0.4; остальные части — жёсткие с дельтой 0.
- Вклад: `bury` (шар радиуса 6), `beard_thin`/`beard_box` (ядро 24×24×24 из `float`, `fastInvSqrt`, коэффициент 0.8), `encapsulate` (вдвое сжатый `bury`, 0.8). Область влияния — объединение рамок, расширенное на 24.
- Добавка входит в `final_density + beardifier` при заполнении кэша ячейки; `getBaseHeight` и поиск высоты для старта используют пустую бороду.
- Порядок слагаемых в ванили зависит от порядка `HashMap` по идентичности, поэтому он недетерминирован; у нас порядок фиксирован (по структуре и чанку старта). Различия возможны лишь в последних битах суммы.
- Старты считаются по требованию и кэшируются (`StructureWorld`), общий кэш для всех потоков; каждому потоку нужен свой `Generator` (в нём `RefCell`-кэши шаблонов и пулов).

## Постановка частей в чанк (`structure/place.rs`, `structure/world.rs`)

Проверено против оракула (`tests/placement.rs`, `tools/oracle/PlacementOracle.java`): блоки, записи таблиц добычи и их сиды для buried_treasure, shipwreck(+beached), ocean_ruin_cold/warm, igloo, village_plains/desert/savanna/taiga/snowy, pillager_outpost, ancient_city, trail_ruins.

- Порядок (`ChunkGenerator.applyBiomeDecoration`): для шага 0..10: структуры этого шага в порядке реестра (по алфавиту id), `setFeatureSeed(decorationSeed, index, step)`, каждый старт, ссылающийся на чанк → `StructureStart.placeInChunk` (область записи: центральный чанк, y от minY+1 до maxY; referencePos = центр рамки первой части по x/z, minY рамки по y); части, пересекающие чанк, получают `postProcess`; индекс растёт на каждую структуру, даже без стартов; затем фичи шага.
- Части меняют своё состояние при постановке (высота, позиция, рамка) → неизменяемый `Start` остаётся для ссылок и Бороды, а `StartEntry` хранит живые копии (`Mutex<Option<Vec<Piece>>>`), клонируемые лениво. TODO планировщика: задачи с общим стартом выполнять в детерминированном порядке.
- `TemplateStructurePiece.postProcess`: рамка размещения = рамка чанка, `placeInWorld(flags 2)`, маркеры данных (`filterBlocks` по рамке!), jigsaw-блоки заменяются `final_state`. Если форма не «известна» — после постановки `updateShapeAtEdge` и пересчёт формы у каждого поставленного блока (`features/block_shape.rs`: лестницы, заборы, решётки, калитки, сундуки, двери, лестницы-стремянки, факелы; остальные виды добавлять по расхождениям).
- Контейнеры с `RandomizableContainer` (сундуки, бочки, воронки, шалкеры…) получают `LootTableSeed = random.nextLong()` — тратят ГСЧ части. `Brushable` берёт таблицу и сид из nbt (правило `append_loot` использует позиционный ГСЧ правила).
- `Capped`-процессор: `limit` — константа в данных; ГСЧ = `LegacyRandom(seed мира).forkPositional().at(позиция шаблона)`, индексы перемешиваются `for i in size..2: swap(i-1, nextInt(i))`, делегат применяется, пока не изменится `limit` блоков.
- Jigsaw-части (`PoolElementStructurePiece`): `SinglePoolElement.place` = `placeInWorld(flags 18, knownShape)` с процессорами `[BlockIgnore(structure_block), JigsawReplacement, процессоры пула, Gravity(WORLD_SURFACE_WG, -1) для terrain_matching]`; legacy-элемент убирает первый и добавляет `BlockIgnore(structure_block, air)` в конец; `List` ставит элементы подряд и обрывается на первой неудаче; `Feature` вызывает размещённую фичу в позиции части (без биом-фильтра).
- В данных ванили `final_state` пазла может содержать лишнюю `]` (`…west=false]]`): `BlockStateParser` игнорирует хвост — `parse_state` делает так же. Это терялась ограда фонарного столба в саванне.

### Артефакты оракула
- Мир оракула нельзя строить с размеченными (tagged) биомами реестра `StructureOracle.registries()`: под водой у пляжа появляется земля вместо песка (первопричину не нашли; Rust совпадает с неразмеченным). Поэтому рельеф строится на `VanillaRegistries`, а код структур получает размеченный `BiomeManager` (`OracleWorld.regionManager()`).
- Заглушка серверного уровня расширена для создания сущностей при постановке (жители, жители-зомби, кошки, верблюды): `worldGenSettings`, `levelData` (числа → 0), `structureManager` без структур, `enabledFeatures`. Сами сущности в Rust пока не создаются.
