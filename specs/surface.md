# Поверхность: SurfaceSystem и surface rules (спецификация)

Своими словами; реализация `surface.rs`, `simplex.rs`, зум биомов в `biome_source.rs`, SHA-256 в `sha256.rs`. Проверка: `tests/surface.rs` против `golden/surface.txt` (настоящий `SurfaceSystem` на `ProtoChunk`).

## Вход и порядок обхода

На входе блоки стадии noise и биомы чанка. Колонки обходятся x снаружи, z внутри. Высота колонки `h` это "первая свободная" по карте WORLD_SURFACE_WG (y самого верхнего не-воздуха + 1, minY для пустой колонки). Карта высот обновляется при каждой записи блока по правилам `Heightmap.update`: запись ниже `h - 2` ее не меняет; не-воздух на y >= h поднимает; воздух на y = h - 1 заставляет искать вниз ближайший не-воздух.

1. Биом колонки: `getBiome(x, y, z)` на y = h (для legacy-источника 0). Для eroded_badlands сначала достраиваются столбы (ниже).
2. Затем `h` читается заново, считается глубина поверхности `(int)(surface(x,0,z)*2.75 + 3 + positional(x,0,z).nextDouble()*0.25)`.
3. Движение вниз от y = h до minY. Воздух сбрасывает счетчик камня и уровень воды; жидкость запоминает уровень воды (y+1 первой жидкости сверху); остальное считается камнем: счетчик камня сверху +1; потолок камня под блоком ищется вниз до первого воздуха/жидкости (`nextCeilingStoneY`, при отсутствии -2032), глубина камня снизу `y - ceiling + 1`. Правила применяются только к блоку, равному default_block; результат (если есть) записывается сразу.
4. Для frozen_ocean и deep_frozen_ocean после колонки добавляются айсберги.

## Контекст правил

- `surfaceDepth`, `surfaceSecondary = surface_secondary(x,0,z)`; `stoneDepthAbove/Below`, `waterHeight` (MIN_INT если воды нет).
- `getMinSurfaceLevel`: по углам 16-блочной ячейки берется `floor(preliminary_surface_level)` в квантованных до 4 блоков координатах (y=0), билинейно (альфы в float: `(x&15)/16f`), `+ surfaceDepth - 8`.
- Биом для условий берется через `getBiome(x, y, z)` на текущем y.
- `steep`: по краям чанка (зажатые соседи) разница высот >= 4 с юга/севера или запада/востока (по картам высот колонок, уже измененным).

## Условия

biome (список), noise_threshold (2D в x,z; 3D с y; границы включительно), vertical_gradient (позиционный ГСЧ `fromHashOf(random_name)`: y <= true -> да, y >= false -> нет, иначе `nextFloat() < lerp`), y_above (`y + [stoneDepthAbove] >= anchor + surfaceDepth*mult`), water (`waterHeight == MIN` или `y + [stoneAbove] >= waterHeight + offset + surfaceDepth*mult`), stone_depth (`depth <= 1 + offset + [surfaceDepth] + (int)map(secondary,-1,1,0,range)`, где depth это stoneBelow для ceiling и stoneAbove в остальных случаях), temperature (`!(температура >= 0.15f)`), steep, hole (`surfaceDepth <= 0`), above_preliminary_surface (`y >= minSurfaceLevel`), not.

Правила: block (имя состояния), sequence (первый не-null), condition, bandlands (полоса глины).

## Температура биома

База из `biome/*.json`. Модификатор frozen: `icePatches = frozenNoise(x*0.05, z*0.05)*7 + infoNoise(x*0.2, z*0.2)`; если `< 0.3` и `infoNoise(x*0.09, z*0.09) < 0.8` -> 0.2. Выше `seaLevel+17` вычитается `(v + y - snow) * 0.05f / 40f`, `v = (float)(simplex(x/8f, z/8f)*8)`. Шумы PerlinSimplex на LegacyRandom(1234)/(3456, октавы -2..0)/(2345).

## Расширения колонны

- eroded_badlands: `buffer = min(|badlandsSurface*8.25|, badlandsPillar(x*0.2,z*0.2)*15)`; при `buffer > 0` до `top = 64 + min(buffer^2*2.5, ceil(|roof(x*0.75,z*0.75)*1.5|*50)+24)` пустые клетки сверху вниз заполняются default_block, если под ними нет воды до первого камня.
- frozen ocean: айсберги из `iceberg_*` шумов, лед и снег с вероятностями 0.01/0.15 по позиционному ГСЧ; в теплой точке (>0.1f) верх -2.

## Полосы глины

192 слоя: терракота, оранжевые полосы через `nextInt(5)+1`, желтые (1), коричневые (2), красные (1), 9-15 белых с серыми краями; ГСЧ `fromHashOf("minecraft:clay_bands")`. Слой: `(y + round(clay_bands_offset(x,0,z)*4) + 192) % 192`.

## Зум биомов

`BiomeManager.getBiome`: блок - 2, квартовые родители, 8 углов, "фиддл" из LCG от обфусцированного зерна (SHA-256, первые 8 байт little-endian), побеждает минимальное расстояние (строгое сравнение). Y квартовой ячейки зажимается в границы мира.

## Ограничения текущей реализации

Состояния блоков сравниваются по имени (все свойства в правилах поверхности стоят по умолчанию). Теги биомов в правилах не поддержаны (их там нет). Нижний мир и Энд сверяются в `tests/dimension.rs`.
