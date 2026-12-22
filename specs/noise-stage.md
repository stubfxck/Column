# Стадия noise (NoiseChunk, аквиферы, жилы руды)

Вход: `noise_settings` измерения, граф density functions (`specs/density-functions.md`), зерно. Выход: блоки чанка 16xHx16. Стадия не зависит от биомов и соседних чанков (кроме чтения шумов), поэтому параллелится без потерь.

## 1. Сетка и ячейки
`cell_width = 4*size_horizontal`, `cell_height = 4*size_vertical` (Overworld: 4 и 8). Чанк делится на ячейки `cell_width x cell_height x cell_width`; `cell_count_y = height / cell_height`, `cell_noise_min_y = floorDiv(min_y, cell_height)`.

## 2. Кэши и маркеры
Значения меняют только два маркера. Остальные это кэши, прозрачные обертки.
- `interpolated(f)`: `f` вычисляется только в углах ячеек (на блочных координатах угла, `y = (cell_y + cell_noise_min_y) * cell_height`), внутри ячейки значение получается интерполяцией. В контексте отдельной точки (не чанка) маркер просто вычисляет `f`.
- `flat_cache(f)`: сетка `(noise_size_xz+1)^2` значений в квартах (`noise_size_xz = 16 / 4 = 4`), значение в клетке квартов вычисляется в точке `(x_quart*4, 0, z_quart*4)`. Запрос возвращает значение ближайшей клетки по `x >> 2`, `z >> 2` (то есть координаты квантуются). Вне сетки значение вычисляется напрямую. Сетки строятся при создании NoiseChunk, от меньших узлов к большим.
- `cache_2d(f)`: помнит последнюю точку `(x, z)` и значение (в данных ванили `f` не зависит от y). `cache_once`, `cache_all_in_cell` и `blend_density` (без смешивания со старым миром) прозрачны.

## 3. Интерполяция
Для каждого интерполируемого узла хранятся два среза углов `slice0` (текущий x) и `slice1` (следующий), индекс `[cell_z][cell_y]`. Цикл заполнения (порядок как в генераторе):
```
initialize_for_first_cell_x: slice0 = углы на cell_x = first_cell_x
for cell_x_index in 0..cell_count_x:
    advance_cell_x: slice1 = углы на cell_x = first_cell_x + index + 1
    for cell_z_index in 0..cell_count_z:
        for cell_y_index in (0..cell_count_y).rev():
            select_cell_yz: восемь углов n000..n111 (x,y,z = 0/1); заполнение кэша ячейки (п. 4)
            for y_in_cell in (0..cell_height).rev():
                update_for_y(factor = y_in_cell / cell_height)
                for x_in_cell in 0..cell_width:
                    update_for_x(factor = x_in_cell / cell_width)
                    for z_in_cell in 0..cell_width:
                        update_for_z(factor = z_in_cell / cell_width)
                        состояние блока (п. 5)
    swap_slices
```
Инкрементальная интерполяция (то, что видят жилы руды): `value_xz = lerp(fy, n0?0, n0?1)` для четырех пар по y; `value_z0 = lerp(fx, xz00, xz10)`, `value_z1 = lerp(fx, xz01, xz11)`; `value = lerp(fz, z0, z1)`, где `lerp(t, a, b) = a + t*(b-a)`.
Внутри заполнения кэша ячейки используется другой порядок (`lerp3`): `lerp(fz, lerp2(...z=0), lerp2(...z=1))`, `lerp2(fx, fy, x00, x10, x01, x11) = lerp(fy, lerp(fx, x00, x10), lerp(fx, x01, x11))`. Порядок операций разный, поэтому биты результата могут отличаться: нужны оба.

## 4. Кэш плотности ячейки
`final_density + beardifier` вычисляется для всех блоков ячейки (при `select_cell_yz`, порядок: y сверху вниз, x, z; индекс `((cell_height-1-y)*cell_width + x)*cell_width + z`), с интерполяторами в режиме `lerp3`. Состояние блока читает значение из этого кэша.

## 5. Состояние блока
1. `aquifer(density)`: если `density > 0`, то `null` (твердый блок), иначе жидкость или воздух (см. п. 6).
2. Если `null` и включены жилы: правило руды (п. 7).
3. Если все еще `null`, берется блок по умолчанию (`default_block`).

## 6. Аквифер
Глобальная жидкость (`FluidPicker`): при `y < min(-54, sea_level)` это лава с уровнем `-54`, иначе `default_fluid` с уровнем `sea_level`. Блок: `fluid_type` если `y < level`, иначе воздух.
Сетка аквиферов: ячейка 16x12x16, смещение выборки `(-5, +1, -5)`. Центр ячейки: `at(gx, gy, gz)` позиционной фабрики `fromHashOf("minecraft:aquifer")`, три вызова `nextInt(10)`, `nextInt(9)`, `nextInt(10)` (порядок x, y, z); координаты центра `gx*16+dx`, `gy*12+dy`, `gz*16+dz`.
Запрос блока `(x,y,z)` при `density <= 0`:
1. `y > skip_sampling_above_y` -> глобальная жидкость. `skip_sampling_above_y = (grid_y(max_adjusted + 12) + 1)*12 + 11 - 1`, где `max_adjusted = (максимум предварительного уровня поверхности по сетке выборки) + 8`.
2. Если глобальная жидкость в точке лава, ответ лава.
3. Из 12 центров вокруг (`x:0..1, y:-1..1, z:0..1` от якоря `(grid_x(x-5), grid_y(y+1), grid_z(z-5))`) выбираются 4 ближайших (квадраты расстояний; при равенстве новый вытесняет прежний `>=`).
4. `similarity(a, b) = 1 - (b - a)/25`. Затем давление барьера между парами (1,2), (1,3), (2,3) с шумом `barrier` (вычисляется не более одного раза); если `density + barrier > 0`, блок твердый (`null`). Иначе возвращается жидкость ближайшего аквифера.
Состояние ближайшего аквифера (`FluidStatus(level, type)`) вычисляется по его центру: по 13 точкам вокруг (смещения чанков из таблицы в коде) берутся предварительные уровни поверхности; затем из шумов `fluid_level_floodedness` и `fluid_level_spread`, `lava` определяются уровень и тип. Для области "глубокой тьмы" (`erosion < -0.225` и `depth > 0.9`) аквифера нет.
Предварительный уровень поверхности: `floor(preliminary_surface_level(x_q, 0, z_q))` на сетке кварт `x_q = (x>>2)<<2` (результат кэшируется).
Константы-float ванили (`-0.225f`, `0.9f`) приводятся к double как есть.

## 7. Жилы руды
`toggle = vein_toggle(контекст блока)`; при `toggle > 0` медь (y 0..50; руда `copper_ore`, сырой блок `raw_copper_block`, заполнитель `granite`), иначе железо (y -60..-8; `deepslate_iron_ore`, `raw_iron_block`, `tuff`). `edge = clampedMap(min(max_y - y, y - min_y), 0, 20, -0.2, 0)`; нужно `|toggle| + edge >= 0.4f`, иначе нет жилы. Случайный источник `at(x,y,z)` фабрики `fromHashOf("minecraft:ore")`: `nextFloat() > 0.7f` -> нет жилы; `vein_ridged >= 0` -> нет; `richness = clampedMap(|toggle|, 0.4f, 0.6f, 0.1f, 0.3f)`; если `nextFloat() < richness && vein_gap > -0.3f`, то руда (или сырой блок при `nextFloat() < 0.02f`), иначе заполнитель.

## 8. Проверка
Оракул (`tools/oracle`) выполняет настоящий ванильный цикл заполнения для 8 чанков x 3 зерен и выдает хэш блоков по секциям; `tests/noise_chunk.rs` требует полного совпадения и присутствия воды, лавы, воздуха, камня, меди, железа, гранита и туфа среди проверенных блоков.
Бородач структур (`Beardifier`) сверяется в `tests/beard.rs`, Нижний мир и Энд в `tests/dimension.rs`. Смешивание со старым миром не поддерживается.
