# Density functions

Дерево функций `f(x, y, z) -> f64` от целых блочных координат. Узлы описаны данными (`data/minecraft/worldgen/density_function/**`, `noise_settings`). Ссылка на другую функцию по имени (`"minecraft:overworld/continents"`) подставляет ее дерево. Число вместо объекта означает константу.

У каждого узла есть границы `min`/`max`. Они влияют на вычисление (короткие пути в `min`/`max`, границы сплайнов), поэтому считаются так же, как в ванили (формулы ниже).

## 1. Узлы

| Тип | Значение | min | max |
|---|---|---|---|
| `constant(c)` | `c` | `c` | `c` |
| `add(a,b)` | `a + b` | `min_a + min_b` | `max_a + max_b` |
| `mul(a,b)` | `a == 0 ? 0 : a*b` (второй аргумент при `a == 0` не вычисляется) | см. п. 2 | см. п. 2 |
| `min(a,b)` | `a < min_b ? a : min(a, b)` (по границам, `b` вычисляется только если нужно) | `min(min_a,min_b)` | `min(max_a,max_b)` |
| `max(a,b)` | `a > max_b ? a : max(a, b)` | `max(min_a,min_b)` | `max(max_a,max_b)` |
| `abs`, `square`, `cube` | `\|x\|`, `x*x`, `x*x*x` | для abs/square: `max(0, min_x)`; для cube: `cube(min_x)` | для abs/square: `max(img(min_x), img(max_x))`; для cube: `cube(max_x)` |
| `half_negative` | `x > 0 ? x : x*0.5` | `img(min_x)` | `img(max_x)` |
| `quarter_negative` | `x > 0 ? x : x*0.25` | `img(min_x)` | `img(max_x)` |
| `invert` | `1.0 / x` | если `min_x<0 && max_x>0`: `-inf`; иначе `img(max_x)` | если `min_x<0 && max_x>0`: `+inf`; иначе `img(min_x)` |
| `squeeze` | `c = clamp(x,-1,1); c/2 - c*c*c/24` | `img(min_x)` | `img(max_x)` |
| `clamp(x, lo, hi)` | `x < lo ? lo : min(x, hi)` | `lo` | `hi` |
| `y_clamped_gradient(from_y,to_y,from_value,to_value)` | `clampedMap(y, from_y, to_y, from_value, to_value)` | `min(from_value,to_value)` | `max(from_value,to_value)` |
| `noise(noise, xz_scale, y_scale)` | `N.get(x*xz_scale, y*y_scale, z*xz_scale)` | `-N.max` | `N.max` |
| `shift_a(noise)` | `N.get(x*0.25, 0.0*0.25, z*0.25) * 4` | `-4N.max` | `4N.max` |
| `shift_b(noise)` | `N.get(z*0.25, x*0.25, 0.0*0.25) * 4` | то же | то же |
| `shift(noise)` | `N.get(x*0.25, y*0.25, z*0.25) * 4` | то же | то же |
| `shifted_noise(shift_x, shift_y, shift_z, xz_scale, y_scale, noise)` | `N.get(x*xz_scale + shift_x, y*y_scale + shift_y, z*xz_scale + shift_z)`; сдвиги вычисляются в этом порядке: x, y, z | `-N.max` | `N.max` |
| `range_choice(input, lo, hi, in_range, out_of_range)` | `lo <= v < hi ? in_range : out_of_range` (вычисляется только выбранная ветка) | `min` по двум веткам | `max` по двум веткам |
| `interval_select(input, thresholds, functions)` | первая `functions[i]`, для которой `v < thresholds[i]`; иначе последняя | `min` по всем | `max` по всем |
| `spline(...)` | см. п. 3 | из сплайна | из сплайна |
| `find_top_surface(density, upper_bound, lower_bound, cell_height)` | см. п. 4 | `lower_bound` | `max(lower_bound, max_upper)` |
| `old_blended_noise(...)` | BlendedNoise, см. `density.rs` | | |
| `end_islands` | см. п. 5 | `-0.84375` | `0.5625` |
| `blend_alpha`, `blend_offset` | константы `1.0` и `0.0` (при отсутствии смешивания со старым миром) | | |
| `blend_density(x)` | `x`; границы бесконечные | `-inf` | `+inf` |
| `interpolated(x)`, `flat_cache(x)`, `cache_2d(x)`, `cache_once(x)`, `cache_all_in_cell(x)` | маркеры способа вычисления, см. п. 6 | границы `x` | границы `x` |
| `beardifier` | поправка от структур, см. стадию noise | `0` | `0` (маркер) |

`img(t)` в таблице: значение преобразования для границы. Для `invert` и `abs/square` особые случаи, как указано.

## 2. Границы mul
Пусть `min1,max1,min2,max2` обозначают границы аргументов.
- `min`: если `min1>0 && min2>0`, то `min1*min2`; иначе если `max1<0 && max2<0`, то `max1*max2`; иначе `min(min1*max2, max1*min2)`.
- `max`: если `min1>0 && min2>0`, то `max1*max2`; иначе если `max1<0 && max2<0`, то `min1*min2`; иначе `max(min1*min2, max1*max2)`.
Если один из аргументов `add`/`mul` константа, узел превращается в умножение или сложение на число: `x*k` или `x + k` (для mul константа `0` не дает короткого пути, `x*k` считается как есть). Границы для `add`: `min+k`, `max+k`; для `mul` при `k >= 0`: `min*k`, `max*k`; при `k < 0`: `max*k`, `min*k`.

## 3. Spline (кубический сплайн)
Сплайн задан координатой (функция-источник, значение приводится к f32) и точками `(location, value, derivative)`; значением точки может быть константа или вложенный сплайн. Все вычисления идут в f32.
- Для значения `input` найти индекс `start` = (первый индекс, где `input < location[i]`) - 1 (двоичный поиск).
- Если `start < 0`: линейное продолжение от первой точки `v + d0*(input - loc0)` (при `d0 == 0` просто `v`), здесь `v` это значение первой точки.
- Если `start == последний`: то же от последней точки.
- Иначе `t = (input - x1)/(x2 - x1)`; `a = d1*(x2-x1) - (y2-y1)`; `b = -d2*(x2-x1) + (y2-y1)`; результат `lerp(t,y1,y2) + t*(1-t)*lerp(t,a,b)`, где `lerp(t,p,q) = p + t*(q-p)`.
Границы сплайна (нужны соседним узлам) вычисляются при построении из границ координаты, значений и производных. Формула в ванили громоздкая (учет линейного продолжения и выпуклости между точками), она реализуется по эталону из оракула.
Из f32 результат расширяется до f64 для остального вычисления.

## 4. find_top_surface
`top = floor(upper_bound(x,y,z) / cell_height) * cell_height` (целое). Если `top <= lower_bound`, вернуть `lower_bound`. Иначе перебирать `by = top, top - cell_height, ... >= lower_bound` и вернуть первое `by`, где `density(x, by, z) > 0`. Если такого нет, вернуть `lower_bound`.

## 5. end_islands
Использует Simplex-шум из Legacy-генератора с зерном мира после пропуска 17292 значений. Функция высоты острова описана в `specs/end.md`.

## 6. Маркеры и кэши
Сами маркеры формулу не меняют, но задают способ вычисления дерева внутри чанка, из-за этого значение может измениться:
- `interpolated(x)`: значение считается только в углах ячеек (ширина 4 блока по x и z, высота по настройкам), внутри ячейки берется трилинейная интерполяция, поэтому в самой точке результат отличается от `x`.
- `flat_cache(x)`: значение зависит только от (x, z) и считается на сетке 4x4 блока (кварты), затем берется значение ближайшей квартовой точки.
- `cache_2d(x)`: кэш по (x, z) для одной точки столбца.
- `cache_once(x)`: кэш последнего вычисленного значения для текущей точки.
- `cache_all_in_cell(x)`: значения всех точек ячейки вычисляются заранее.
Подробности и порядок заполнения в `specs/noise-stage.md`.

## 7. Привязка шумов
Каждому `noise`-узлу нужен экземпляр NormalNoise: `NormalNoise.create(root.fromHashOf("minecraft:<имя шума>"), params)`, где `root = Random(seed).forkPositional()` (для Overworld это Xoroshiro). Параметры (`firstOctave`, `amplitudes`) берутся из `data/minecraft/worldgen/noise/<имя>.json`. Один экземпляр на имя шума в мире.

## 8. Тесты
Оракул должен выдавать для нескольких зерен и набора точек значения корневых функций роутера (`continents`, `erosion`, `temperature`, `vegetation`, `ridges`, `depth`, `final_density` без интерполяции) и значения `min/max` для каждого узла, чтобы сверять и вычисления, и границы побитово.
