# Blender 平滑法线烘焙工具（TOOL-02，`tools/blender/`）

> **验证状态警告：** 本机当前无 Blender 5.2 / 可用 Python 环境，Blender 运行时与 headless 自测脚本**需在具备 Blender 5.2 的环境另行验证**；未在本机声称运行通过。

本目录交付 [`bake_smooth_normals.py`](bake_smooth_normals.py) 与 [`headless_selftest.py`](headless_selftest.py)，用于在 Blender 5.2 中把按位置焊接、面积加权的平滑法线转换到切线空间，并按 [`docs/asset_spec.md`](../../docs/asset_spec.md) §6 写入 glTF 自定义顶点属性 `_SMOOTH_NORMAL`。实现为 clean-room 代码，采用仓库一致的 **MIT OR Apache-2.0** 双许可（见各文件头部 SPDX 标识）；未复制任何 GPL 项目（如 `PaoloESAN/gacha-setup`）的代码、着色器图、模型或贴图。

规范依据：[`docs/asset_spec.md`](../../docs/asset_spec.md) §6.1~§6.4、[`docs/architecture.md`](../../docs/architecture.md) §8.2。

## 1. 文件与依赖

| 文件 | 说明 |
| --- | --- |
| `bake_smooth_normals.py` | 纯算法函数 + Blender 5.2 烘焙/导出脚本。纯算法部分不依赖 `bpy`，可在普通 Python 环境中导入与审阅；Blender 部分在导入时按需加载 `bpy`。 |
| `headless_selftest.py` | 在 Blender 5.2 headless 环境运行的端到端自测：纯数学检查 + 测试网格构建/烘焙/属性检查 + 原始法线/切线未篡改检查 + glTF 导出检查。 |

前置要求（需 Blender 5.2 环境验证）：Blender 5.2，网格提供 `TEXCOORD_0`（至少一个 UV 层，用于 Blender `calc_tangents` 推导与 glTF 导出一致的 `TANGENT`）。脚本只接受三角形/四边形，遇到 N-gon（边数 > 4）直接报错并以非零码退出。

## 2. 用法

### 2.1 Blender 5.2 命令行（后台模式）

在仓库根目录执行：

```powershell
# 处理 .blend 并导出 .gltf（或 .glb）
blender --background --factory-startup `
    --python tools/blender/bake_smooth_normals.py -- `
    --input path/to/character.blend --output path/to/character.gltf

# 兼容模式：额外写入第二个 UV 层 TexCoord1（glTF TEXCOORD_1）
blender --background --factory-startup `
    --python tools/blender/bake_smooth_normals.py -- `
    --input path/to/character.blend --output path/to/character.glb --write-uv1

# 处理当前场景但只烘焙、不导出（例如在 Blender 内调试）
blender --background --factory-startup `
    --python tools/blender/bake_smooth_normals.py
```

`--input` 支持 `.blend`、`.gltf`、`.glb`；省略时处理当前场景中的所有网格对象。`--output` 支持 `.gltf`（`GLTF_SEPARATE`）与 `.glb`；省略时不执行导出。脚本会先对场景内所有网格对象完成 N-gon 预检，任一对象含 N-gon 即整体中止且不写出输出文件。

失败路径（解析错误 `2`，N-gon/烘焙/导出错误 `1`）会向 stderr 输出 `ERROR: ...`，并显式以非零码退出——包括在 Blender 嵌入 Python 可能忽略 `SystemExit` 的情况下也通过 `os._exit(code)` 保证退出码非零。也可额外给 Blender 加 `--python-exit-code 1` 以便捕获未预期异常。

### 2.2 模块调用

在 Blender 5.2 脚本中：

```python
import sys
sys.path.insert(0, "tools/blender")
import bake_smooth_normals as bake

bake.check_object_no_ngons(obj)          # 仅检查，含 N-gon 时抛 NgonsRejected
triangle_count = bake.bake_object(obj, write_uv1=False)
bake.export_gltf("path/to/character.gltf")
```

纯算法函数在 Blender 外也可导入（不会因缺少 `bpy` 失败），例如 `oct_encode`、`oct_decode`、`quantize_weld_key`、`compute_welded_group_normals`、`resolve_welded_smooth_normals`、`gram_schmidt_tbn`、`project_smooth_normal_to_tangent_space`、`encode_tangent_space_smooth_normal`、`pack_smooth_normal_vec4`、`assert_no_ngons`。

### 2.3 Headless 自测（需 Blender 5.2）

在具备 Blender 5.2 的机器上执行：

```powershell
blender --background --factory-startup --python tools/blender/headless_selftest.py
```

自测会清空场景并创建临时测试网格，覆盖：

- 纯数学：八面体编码/解码往返误差 `<= 1e-4`、`sign_oct(-0.0) == +1.0`、零向量拒绝、`quant = 1e-4` 与焊接键舍入；硬边立方体 24 个分点经焊接后平滑法线连续且单位化；Gram-Schmidt TBN 与 `B = cross(N, T) * sign(TANGENT.w)`；退化三角形/孤立顶点回退到原始 `NORMAL`；N-gon 检查拒绝。
- Blender 5.2 运行时：构建硬边立方体（四边形）→ 烘焙 → 确定性三角化 → 检查 `_SMOOTH_NORMAL` 的每个分量（`xy ∈ [0,1]`、`z == 0.0`、`w == 1.0`）与解码后经各角 TBN 重建的对象空间平滑法线连续性；检查原始 `NORMAL` 仍为平面面法线、且对已三角化网格烘焙后 `NORMAL`/`TANGENT`/`TANGENT.w`/`TEXCOORD_0`/拓扑未变；N-gon 网格在修改前被拒绝且网格保持原状；临时导出 glTF 验证 `_SMOOTH_NORMAL` 访问器为 `VEC4`、`componentType = 5126`（FLOAT）、`normalized = false`、每 glTF 顶点一条，并验证 `--write-uv1` 产生 `TEXCOORD_1`。

任何检查失败会打印 traceback 并以非零退出码结束；全部通过时逐项打印 `PASS: ...` 并输出 `OK: N/N TOOL-02 headless self-tests passed`。

## 3. 参数

| 参数 | 默认 | 含义 |
| --- | --- | --- |
| `--input PATH` | 无（处理当前场景） | 输入文件：`.blend` 打开主文件；`.gltf`/`.glb` 以空场景导入；其他扩展名错误退出。 |
| `--output PATH` | 无（只烘焙不导出） | 输出 `.gltf`（`GLTF_SEPARATE`）或 `.glb`；导出时强制 `export_attributes=True`、`export_normals=True`、`export_tangents=True`、`export_texcoords=True`、`export_yup=True`、`export_apply=False`、`export_format` 与扩展名一致。 |
| `--write-uv1` | 关闭 | 额外写入 Blender UV 层 `TexCoord1`（glTF `TEXCOORD_1`）作为兼容辅助；**运行时唯一读取 `_SMOOTH_NORMAL`，不得让下游测试依赖 `TexCoord1`**。 |

## 4. 与 `docs/asset_spec.md` §6 的逐条对齐

| 规范条目 | 脚本/文档行为 |
| --- | --- |
| **§6.1 属性名与访问器** | 精确写入 `_SMOOTH_NORMAL`。Blender 网格中存储为 `FLOAT4`（4D Vector）类型、`CORNER` 域的自定义属性；Blender 5.2 glTF 导出器在 `export_attributes=True` 时对以下划线开头的属性导出为 glTF 自定义顶点属性 `_SMOOTH_NORMAL`，访问器 `VEC4`、`componentType = 5126 (FLOAT)`、`normalized = false`、每个导出后的 glTF 顶点一条。 |
| **§6.1 四分量布局** | `pack_smooth_normal_vec4` 固定输出 `(x, y, 0.0, 1.0)`：`x/y` 为八面体编码 U/V 且钳位在 `[0,1]`；`z == 0.0`；`w == 1.0`（有效标记）。`validate_smooth_normal_vec4` 按 `1e-5` 容差校验 `xy ∈ [0,1]`、`z == 0`、`w ∈ {0,1}`。 |
| **§6.1 八面体公式** | `sign_oct(x) = +1.0 if x >= 0.0 else -1.0`（零含 `-0.0` 取正号）；`oct_encode` 逐步实现 `l1 = |nx|+|ny|+|nz|`、零长度报错、`p = (nx/l1, ny/l1)`、`n.z < 0` 折叠 `((1-|p.y|)*sign_oct(p.x), (1-|p.x|)*sign_oct(p.y))`、存储 `clamp(p*0.5+0.5, 0, 1)`；`oct_decode` 逐步实现 `p = (2x-1, 2y-1)`、`z = 1-|p.x|-|p.y|`、`z < 0` 折叠后 `normalize(vec3(p.x, p.y, z))`。 |
| **§6.2 切线空间基** | Blender 侧调用 `mesh.calc_tangents(uvmap=UV0)` 读取与 glTF 导出器相同的每角原始法线（`corner_normals`）、切线（`loops.tangent`）与手性（`bitangent_sign`，对应 `TANGENT.w`）；纯算法 `gram_schmidt_tbn` 严格执行 `N = normalize(NORMAL)`、`T = normalize(TANGENT.xyz - N * dot(N, TANGENT.xyz))`、`B = cross(N, T) * sign(TANGENT.w)`（`w >= 0` 取 `+`，否则 `-`）；切线空间分量顺序为 `(dot(smooth, T), dot(smooth, B), dot(smooth, N))` 并归一化。缺少 UV0 时导出器同样无法提供 `TEXCOORD_0`/标准切线基，脚本明确报错退出；原始 `NORMAL`/`TANGENT` 不被覆写。 |
| **§6.3 焊接键** | `QUANT = 1e-4`；`quantize_weld_key` 按 `round(coord / quant)` 量化三元组，实现与 Rust `f64::round` 一致的“半值远离零”舍入；同键顶点组成焊接组。 |
| **§6.3 面积加权与回退** | 对每个三角形计算 `cross(p1-p0, p2-p0)`、面积 `0.5 * |cross|` 与单位几何法线，将 `face_normal * area` 累加到三个顶点的焊接组；退化三角形（`|cross| <= 1e-12`）贡献视为 0；每个焊接组累加结果归一化；若累加长度近似 0（退化/孤立顶点），按循环角回退到该角原始 `NORMAL` 的归一化值，若原始 `NORMAL` 也无效则报错。确定性与运行时一致：按 Blender 多边形（三角形）升序、每个三角形三个顶点按顺序累加。 |
| **§6.3 存储与独立性** | `_SMOOTH_NORMAL` 存储切线空间编码；不修改原始 `NORMAL`、`TANGENT`、`TEXCOORD_0`（自测断言逐项未变）；`CORNER` 域保证硬边/UV 接缝处每个 glTF 顶点使用自己的 TBN 编码，而对象空间平滑法线按位置焊接保持一致。`Bevy` 侧 `_SMOOTH_NORMAL` 格式为 glTF `VEC4` `FLOAT`。 |
| **§6.4 导出前置步骤** | 先检查每个多边形的 `len(poly.vertices) > 4`（N-gon），命中则抛 `NgonsRejected`（含面索引与边数），CLI 以非零退出码退出且不写出输出；随后用固定参数 `quad_method='FIXED'`、`ngon_method='EAR_CLIP'` 执行确定性三角化（仅允许三角形/四边形，四边形固定沿第 0、2 顶点切分）；再执行焊接、面积加权、切线空间转换与 §6.1 编码。 |
| **§6.4 可选 `TexCoord1`** | `--write-uv1` 追加名为 `TexCoord1` 的 UV 层，glTF 导出为 `TEXCOORD_1`；由于 Blender glTF 导出器执行 `v -> 1 - v`，脚本在 Blender UV 层中预存 `(x, 1 - y)`，使导出后的 `TEXCOORD_1` 恰好等于 `(x, y)`。**兼容辅助用途，运行时唯一读取 `_SMOOTH_NORMAL`。** 假定网格原有一个 `TEXCOORD_0` 层；若已有更多 UV 层，`TexCoord1` 会追加为最后一个 UV 层。 |
| **§6.4 文档与自测** | 本 README 与 `headless_selftest.py`；本机无 Blender 5.2 / 可用 Python 环境，未运行验证，状态标注见文首与下文。 |

## 5. 实现细节与限制

- **Blender 自定义属性类型**：使用 Blender 5.2 的 `FLOAT4` 属性（4D 向量，`CORNER` 域）而非 `FLOAT_COLOR`，避免被 Blender glTF 导出器当作顶点色参与 `COLOR_0`/额外顶点色导出。Blender 5.2 glTF 导出器将其按 `VEC4` `FLOAT` 自定义属性导出。
- **不应用修改器**：导出固定 `export_apply=False`，保留骨骼修改器与 Morph/Shape Keys；会改变拓扑的修改器应在烘焙前应用，否则导出几何与烘焙几何可能不一致。
- **切线基与 UV0 一致**：烘焙显式用 `mesh.uv_layers[0]`（glTF `TEXCOORD_0`）调用 `calc_tangents`；导出期间临时把 `active_index`/`active_render_index` 指向 `uv_layers[0]` 以匹配 Blender glTF 导出器默认的 `calc_tangents()` 行为，导出后恢复原选择。`--write-uv1` 创建 `TexCoord1` 后也会恢复原 active/render UV 选择。
- **只处理网格对象**：场景中 `type == 'MESH'` 的对象全部处理；非网格对象忽略。
- **N-gon 拒绝先于任何修改**：先对所有对象预检，再逐个三角化与烘焙，避免部分对象被修改后才发现错误。
- **原始数据不被覆写**：脚本只新增/替换 `_SMOOTH_NORMAL`（以及可选 `TexCoord1`）属性，不写自定义拆分法线，不修改 UV0、原始 `NORMAL`/`TANGENT`。
- **无外部依赖**：仅使用 Blender 5.2 内置 `bpy` 与 Python 标准库；不读取 `refs/`，不生成或提交 `*.blend` 文件。

## 6. 静态核对与验证状态

本次交付在本机完成静态核对：

- 对照 `docs/asset_spec.md` §6.1~§6.4 逐条核对八面体编码/解码公式与符号、`quant = 1e-4`、`z = 0.0`、`w = 1.0`、TBN/Gram-Schmidt 与 `B = cross(N, T) * sign(TANGENT.w)`、N-gon（边数 > 4）拒绝与固定参数三角化。
- 核对无 GPL 代码/资产复制；文件头部采用 `SPDX-License-Identifier: MIT OR Apache-2.0`，与仓库许可一致。
- 核对无旧项目遗留引用、无 `refs/`、无 `*.blend`、无临时文件入库。

**未在本机验证的项目（需 Blender 5.2 环境另行验证）**：

- `bake_smooth_normals.py` 在 Blender 5.2 中的实际运行（`FLOAT4` 属性创建、`calc_tangents`、编辑模式确定性三角化、glTF 导出器参数与访问器输出）。
- `headless_selftest.py` 在 Blender 5.2 headless 模式下的实际执行与全部断言结果。
- 本机亦无可用 Python 运行环境，因此未执行纯 Python 运行时检查；上述结论均来自静态审阅。
