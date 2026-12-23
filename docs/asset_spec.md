# 资产规范：`bevy_hoyo_npr` 贴图、glTF 与合成夹具契约

状态：**已冻结（FND-02）**。所属 Epic：`#1`。模块边界与类型定义见 [`architecture.md`](architecture.md)，背景方案见 [`plan.md`](plan.md)。

本文是 `MAT-07` 运行时贴图诊断、`TOOL-01` 离线校验/打包、`FND-04`/`FND-05` Golden 夹具、`MAT-02` glTF 转换与 `TOOL-02` Blender 平滑法线导出的**唯一规范依据**。后文所有表项均为硬约束；下游 Issue 不得私自放宽、改名或另造通道语义。与本文冲突的旧实现或社区资料一律以本文为准，并须按 [`agents/domain.md`](agents/domain.md) 显式标注冲突。

## 1. 适用范围、规范地位与合规边界

### 1.1 适用范围

- 覆盖 `AnimeCharacterMaterial` 的 6 个贴图槽位语义、通道打包、`ChannelSwizzle`、色彩空间/Mipmap/寻址/压缩约束、`.meta` 模板、glTF 自定义顶点属性 `_SMOOTH_NORMAL`、glTF `extras` / `bevy_skein` 组件约定，以及 `assets/fixtures/golden/` 合成夹具契约。
- 任何贴图（无论来自 Golden 夹具、生产资产、测试构造还是 `hoyo-npr-tools` 输出）只要绑到 `AnimeCharacterMaterial` 的 6 个槽位或由运行时贴图诊断检查，就必须满足第 2~5 节。
- 生产资产可使用 KTX2 / DDS 等容器，但**决定格式合法性的不是文件后缀，而是运行时 `Image` 的实际纹理格式、通道数、Mipmap 层数、采样器设置与本文约束表**；Golden 夹具强制使用 PNG + `.meta` 以最小化体积并做确定性校验。

### 1.2 合规边界（硬规则）

- 仓库**绝不提交** HoYoverse 或其他游戏的原始模型、贴图、动画、着色器或反编译产物；不复制 GPL 代码、着色器图资产、`.blend` 文件或 GPL 项目的模型/贴图。
- `refs/` 仅作为本地参考素材存在，已由 `.gitignore` 忽略，**绝不入库**；`*.blend`、`tests/output/`、`screenshots/` 同样禁止入库。提交前必须核对暂存区零 `refs/`、零 `*.blend`、零临时文件。
- Golden 夹具必须是**纯程序化自制**（第 9 节），只使用数学公式、固定种子与基础几何，不得嵌入任何外部图像/网格；`PaoloESAN/gacha-setup` 等社区资料只作概念参考，不复制其任何资产或代码。
- 本仓库代码与资产采用 `MIT OR Apache-2.0` 双许可；新增脚本/生成器文件须带与仓库一致的许可声明或遵循仓库现有许可。
- 本机缺少 Blender 5.2 或 Web/Mobile/Metal 环境时，相关验证状态必须标注“需另行验证”，不得虚报通过。

## 2. 6 贴图槽位语义与双预设对照

`AnimeCharacterMaterial`（见 [`architecture.md`](architecture.md) 第 3.3 节）固定 6 个纹理槽位、6 个采样器槽位；`material_kind` 与 `packed_map_b_role` 决定同一槽位在不同预设/部位下的语义。任何材质绑定都不得超过 6 张纹理。

### 2.1 槽位总表

| 槽位（`AnimeCharacterMaterial` 字段） | 色彩空间 | Genshin（`GenshinClassic`） | ZZZ（`ZzzHybridPbr`） | 必需性 |
| --- | --- | --- | --- | --- |
| `base_color` | sRGB（`*Srgb` 格式 / `.meta` `is_srgb: true`） | 基础漫反射色图；A 通道保留为透明裁切/特效遮罩，不透明角色主表面与 Golden 夹具一律 `A = 1.0` | 基础色图（`BaseColor`）；A 通道同上，不透明主体一律 `A = 1.0` | 两预设所有材质必需 |
| `normal` | Linear | 切线空间法线（可选；面部/身体可省略，但绑定则必须合规） | 切线空间法线（标配，`Body`/`Face`/`Hair`/`Metal` 均必需） | Genshin 可选；ZZZ 必需 |
| `packed_map_a` | Linear | `LightMap`（ILM）：R 高光/金属强度、G 阴影 AO、B 高光阈值、A 材质分区 ID（第 3.1 节） | `Mix1`：R ShadingID、G Metallic、B SpecularMask（第 3.6 节） | 两预设所有材质必需（`Face` 也绑定对应 `LightMap`/`Mix1`） |
| `packed_map_b` | Linear（`FaceSDF` 为 16 位单通道） | 按 `material_kind`/`packed_map_b_role`：`Face`→`FaceSDF`、`Metal`→`MetalMap`、`Hair`→`HairSpec`、`Body`→未使用（`Unused`） | 按 `material_kind`/`packed_map_b_role`：`Face`→`FaceSDF`；`Body`/`Hair`/`Metal`→`Mix0` | Face 必需；Genshin Hair/Metal 按用途；其余可空 |
| `ramp_lut` | Linear、无 Mipmap、Clamp、无压缩 | 10 行昼夜 Ramp：`256×10`（第 3.2 节） | 5 ID × 5 层级曲线图集：`256×25`（第 3.8 节） | 两预设所有材质必需 |
| `matcap_array` | Linear、无 Mipmap、Clamp、无压缩 | 未使用；材质 key 恒为 `HAS_MATCAP_ARRAY = false` | `Texture2DArray` 多层 MatCap（第 3.9 节）；`Body`/`Hair`/`Metal` 使用；`Face` 可为空 | ZZZ 可选（启用 MatCap 时必需）；Genshin 禁止绑定有效数组 |

### 2.2 `PackedMapBRole` 与部位绑定矩阵

`config.packed_map_b_role` 为 `Auto` 时按 [`architecture.md`](architecture.md) 第 3.4 节解析；Golden 材质一律显式写出解析后的角色（`FaceSdf`/`MetalMap`/`HairSpec`/`Mix0`/`Unused`），便于校验。完整绑定矩阵：

| 预设 | `material_kind` | `packed_map_b_role` | `packed_map_b` 语义 | 其他槽位备注 |
| --- | --- | --- | --- | --- |
| `GenshinClassic` | `Body` | `Unused` | 不绑定（或忽略） | `base_color` + 可选 `normal` + `packed_map_a`(ILM) + `ramp_lut`(10 行) |
| `GenshinClassic` | `Face` | `FaceSdf` | 16 位面部 SDF 阈值图（第 3.5 节） | `packed_map_a` 的 A 提供面部 Ramp 分区 ID |
| `GenshinClassic` | `Hair` | `HairSpec` | 头发高光贴图（第 3.4 节） | `packed_map_a`(ILM) + `ramp_lut` |
| `GenshinClassic` | `Metal` | `MetalMap` | 视角空间金属映射（第 3.3 节） | `packed_map_a`(ILM) + `ramp_lut` |
| `ZzzHybridPbr` | `Body` | `Mix0` | Roughness/MatCap/Emissive 复合贴图（第 3.7 节） | `normal` + `packed_map_a`(Mix1) + `ramp_lut`(5×5) + `matcap_array` |
| `ZzzHybridPbr` | `Face` | `FaceSdf` | 16 位面部 SDF 阈值图 | `normal` + `packed_map_a`(Mix1，ShadingID 使用面部曲线) + `ramp_lut`；`matcap_array` 可空，面部不启用 MatCap/Emissive |
| `ZzzHybridPbr` | `Hair` | `Mix0` | 同上；头发高光用解析式公式（MAT-05） | `normal` + `Mix1` + `5×5 Ramp` + `matcap_array` |
| `ZzzHybridPbr` | `Metal` | `Mix0` | 同上；配合 `Mix1.G` Metallic 与 MatCap | 同 `Hair` |

- 显式 `packed_map_b_role` 与上表不兼容（如 `GenshinClassic` + `Mix0`、`ZzzHybridPbr` + `MetalMap`）时必须触发 `UnsupportedSlotRole` 诊断并按失败处理，不得静默按其他角色解释。
- `Face` 材质在 ZZZ 预设下仍绑定 `Mix1`（`packed_map_a`）：`G = 0`（面部非金属）、`B` 为面部高光遮罩、`R` 给出 `ShadingID` 以便 `FaceSDF` 阴影结果驱动对应 Ramp 曲线；`Mix0` 不参与 `Face`。

## 3. 通道打包格式与 `ChannelSwizzle` 规则

所有 RGB(A) 通道值除特别说明外均归一化到 `[0, 1]`；通道语义使用**swizzle 之后**的 `R/G/B/A`（由 `ChannelSwizzle::apply` 输出）。Golden 纹理像素值必须按本节公式由确定性生成器产生（见第 9 节）。

### 3.1 Genshin `LightMap`（ILM，绑定到 `packed_map_a`）

| 通道 | 语义 | 取值 / 使用约定 |
| --- | --- | --- |
| `R` | 高光/金属强度乘子（`LightMap.r`） | `[0, 1]`，Genshin 高光公式中作为 `LightSpecColor * SpecMulti * LightMap.r * spec` 的乘子 |
| `G` | 阴影 AO / 阴影权重（`LightMap.g`） | `[0, 1]`，与顶点色 `COLOR_0.r` 及 Half-Lambert 结合计算阴影权重 |
| `B` | 硬边高光阈值（`LightMap.b`） | `[0, 1]`，用于 `step(1.0 - B, max(N·H, 0)^Shininess)` 硬边裁切 |
| `A` | 材质分区 ID（`LightMap.a`） | 量化索引 `zone = clamp(floor(A * 5.0), 0, 4)`；Golden 采用 5 个带中心：`0.1, 0.3, 0.5, 0.7, 0.9`（8 位值 `26, 77, 128, 179, 230` 近似对应 zone 0..4；实现校验按公式而非固定字节） |

- ILM 为 Genshin 的**辅助贴图**：Linear、无有损压缩；`A` 的分区边界与 `B` 的硬边阈值对块压缩串扰极敏感，任何有损压缩都视为 `CompressionForbidden`。

### 3.2 Genshin 10 行昼夜 Ramp（绑定到 `ramp_lut`）

- 尺寸与格式：**`256×10` RGBA8**（RGB 为 Ramp 颜色，A=255/1.0），Linear、无 Mipmap、ClampToEdge、无压缩。
- 兼容原版 `256×20`：原版 Genshin 的 `Body/Hair_Shadow_Ramp` 为 `256×20`，每一逻辑行由上下两行相同像素组成（10 逻辑行 = 5 zone 白天 + 5 zone 夜晚）。采样仍使用 `v_center(row) = (row + 0.5) / 10.0`，该 V 落在 `256×20` 中重复两行的交界处，Linear 过滤取两行相同颜色的平均，因此渲染结果与 `256×10` 完全一致；`diagnostics` 对 Genshin `256×10` 与 `256×20` 均视为合法，其他高度仍报 `DimensionMismatch`。
- 行布局（图像 `y = 0` 为第一行，自上而下）：`row = zone + (night ? 5 : 0)`，即 **行 0..4 = 白天暖影（zone 0..4），行 5..9 = 夜晚冷影（zone 0..4）**。
- 列布局：`u ∈ [0, 1]` 从左到右为阴影 → 受光方向渐变；行中心 `v_center(row) = (row + 0.5) / 10.0`。
- 采样规则（唯一）：
  - `u_ramp = clamp(HalfLambert * (1.0 / ramp_shadow_range - 0.003), 0.0, 0.997)`，其中 `ramp_shadow_range = config.ramp_shadow_range`（默认 `0.5`，要求 `> 0.003`）；末尾 `0.997` 钳位用于避开贴图最右列，防止精度黑边。
  - 分别采样 `c_day = sample(u_ramp, v_center(zone))`、`c_night = sample(u_ramp, v_center(5 + zone))`，再按 `AnimeDayNight.weight` 在 `[0, 1]` 钳位后做线性插值 `lerp(c_day, c_night, weight)`。**不得**直接用一个 V 坐标跨行双线性采样（会串入中间行造成色行渗色）。
- Golden 生成器必须保证每行内颜色随 `u` 单调平滑、白天段与夜晚段整体色温不同，且任意相邻行不共享完全相同的像素行（便于检查行串色）。

### 3.3 Genshin `MetalMap`（绑定到 `packed_map_b`，`role = MetalMap`）

| 通道 | 语义 | 取值 / 约定 |
| --- | --- | --- |
| `R` | 金属高光强度乘子（`metal_spec_intensity`） | `[0, 1]`，0 = 无金属高光 |
| `G` | 金属漫反射明暗遮罩（`metal_diffuse_mask`） | `[0, 1]`，0.5 = 中性；乘入金属漫反射色 |
| `B` | 视角空间采样偏移强度（`metal_view_shift`） | `[0, 1]`，映射为 `(B - 0.5)` 的视角空间 XY 偏移（`0.5` = 不偏移） |
| `A` | 保留 | 必须为 `1.0` |

- 材质 `kind = Metal` 且预设 Genshin 时绑定；Linear、无有损压缩。

### 3.4 Genshin `HairSpec`（绑定到 `packed_map_b`，`role = HairSpec`）

| 通道 | 语义 | 取值 / 约定 |
| --- | --- | --- |
| `R` | 头发主高光遮罩（`hair_spec_mask`，主瓣） | `[0, 1]`，中性值 = **`1.0`**（主瓣全开）；`0` = 关闭主瓣。**不是**整体高光倍率 |
| `G` | 高光位移/层偏移（`hair_spec_shift`） | `[0, 1]`，中性 = **`0.5`**；shader 使用 `(G - 0.5)` 作为切线偏移 |
| `B` | 次高光/各向异性遮罩（`hair_spec_secondary`，副瓣） | `[0, 1]`，中性 = **`0.5`**；`0` = 关闭副瓣；shader 副瓣贡献再乘 `0.5` |
| `A` | 保留 | 必须为 `1.0` |

- 材质 `kind = Hair` 且预设 Genshin 时绑定；Linear、无有损压缩。
- 着色公式（冻结，`anime_material.wesl` 与 `shading_ref::eval_genshin_pixel` 一致）：
  - 整体高光强度 = `specular_color.rgb * specular_intensity * LightMap.r`；
  - 硬边高光 = `specular_color.rgb * specular_intensity * LightMap.r * hard_spec`；
  - 解析丝发高光 = `specular_color.rgb * specular_intensity * LightMap.r * analytic_hair_highlight(tangent, normal, half_dir, hair_shininess, G - 0.5, R, B)`；
  - 高光带宽度由 `AnimeMaterialConfig.hair_shininess`（uniform）控制，默认 `16.0`；`<= 0.0` 回退到 `16.0`。
- **Blender PrimoToon → `bevy_hoyo_npr` 完整映射表**：

| Blender 参数/贴图 | `bevy_hoyo_npr` 对应 |
| --- | --- |
| `SP Color`（面板值，通常为 sRGB） | `AnimeMaterialConfig.specular_color`（Linear RGB；若从 Blender 面板直接取色，先经 `srgb_to_linear_rgb` 解码） |
| `SP Multiplier × MT Specular Scale` | `AnimeMaterialConfig.specular_intensity`（例如 `0.05 × 1.5 = 0.075`） |
| `SP Shininess`（如 Blender 实测 `5.4`） | `AnimeMaterialConfig.hair_shininess`（默认 `16.0`，设为 `5.4` 得宽软丝滑高光带） |
| `HairSpec.R` | `1.0` = 主瓣全开（中性）；不要把它当整体强度，倍率交给 `specular_intensity` |
| `HairSpec.G` | `0.5` = 零切线偏移（中性） |
| `HairSpec.B` | `0.5` = 副瓣中性（按贴图遮罩启用） |

### 3.4.1 Genshin 描边色板 `outline_palette` 色彩空间契约

- `AnimeCharacterMaterial.outline_palette: Option<[[f32; 3]; 5]>` 的每个元素始终是 **Linear RGB**，与 Bevy 其它颜色字段一致；`anime_outline.wesl` 直接把该数值写入 Linear 渲染目标，不做任何运行时 sRGB 解码或光照压暗。
- `None` 使用内置 `GENSHIN_OUTLINE_PALETTE`（Linear）；`with_outline_palette(Some(..))` 按 Linear 原样设置（用于已有 Linear 常量或 GPU 测试）。
- Blender 节点面板 / 美术取色器给出的描边色通常是 **sRGB** 显示值，直接按 Linear 传入会明显偏亮（如粉色）。请使用构造期 CPU 转换 API：
  - `AnimeCharacterMaterial::with_outline_palette_srgb(palette)`：仅做 sRGB → Linear 解码；
  - `AnimeCharacterMaterial::with_outline_palette_srgb_scaled(palette, darken)`：先 sRGB → Linear 解码，再整体乘 `darken`（如 `0.72` 近似 Blender `Group.001` Ambient/Lit/Shadow 压暗）；
  - 独立辅助函数：`srgb_to_linear_channel` / `srgb_to_linear_rgb` / `outline_palette_darken`。
- 转换全部在构造期 CPU 完成，**零额外 uniform / 绑定**，也不改变 `anime_outline.wesl` 的 palette 输出路径；既有 Linear 契约与测试保持兼容。

### 3.5 `FaceSDF` 面部阈值图（绑定到 `packed_map_b`，`role = FaceSdf`，双预设通用）

- 文件与格式：**16 位单通道灰度 PNG**（PNG color type 0 / bit depth 16；Golden `face_sdf.png` 为 `64×64`），Linear、无 Mipmap、ClampToEdge、无压缩。运行时加载值域为无符号 16 位归一化 `[0, 1]`（Bevy 0.20 对灰度图设 `expand_grayscale: false`，加载为 `R16Unorm`；实现可用等价的无损 16 位/浮点单通道未压缩格式）。
- 值语义：`T(u, v) ∈ [0, 1]` 为阴影阈值；`0` 表示最容易进入阴影（背光阈值最低），`1` 表示最晚进入阴影（迎光阈值最高）。UV 与面部网格 `TEXCOORD_0` 对齐，禁止在采样后对阈值直接加减常数偏移。
- 采样约定（MAT-06/MAT-04/MAT-05 必须一致）：
  - `F`、`R` 来自 `AnimeFaceUniform.face_forward/face_right`（头部世界空间前向/右向）；主光方向 `L` 先投影到角色 XZ 水平面并归一化（压平相对头部的垂直分量）。
  - 可选的 XZ 水平旋转微调矩阵（`AnimeFaceUniform.light_xz_rotation`）作用于投影后的 `L`，再计算 `s = clamp((-dot(F, L) + 1.0) * 0.5, 0.0, 1.0)`（`0` = 正对受光，`1` = 背光）。
  - 水平翻转：`u = if dot(R, L) > 0.0 { 1.0 - uv.x } else { uv.x }`，`v = uv.y`；取 `T = sample(face_sdf, (u, v)).r`。
  - 阴影判定：`s > T` 进入阴影；边界使用软过渡以实现平滑移动（具体软宽度由共享 `sdf.wesl` 实现，但不得改变 `s`/`T` 的定义与比较方向）。
- Golden `face_sdf.png` 排布：按确定性公式填满 0..65535（至少包含 0 与 65535 两端像素，且沿 U/V 变化平滑），manifest 注明 `role = "face_sdf"`；生成器自测包含已知坐标像素值断言。

#### 3.5.1 Face 独立柔和阴影色（可选，替代合成 `Face_Shadow_Ramp`）

- `AnimeMaterialConfig` 可选字段（默认均为 `None`，保持既有 `Face` 走 `ramp_lut` 采样路径 **100% 像素一致**）：
  - `face_shadow_day_tint: Option<[f32; 3]>`：Linear RGB 白天阴影色（例如 Blender `HoYoverse - GI Face` 的 `Warm Shadow Color [0.9765, 0.8027, 0.8027]`）；
  - `face_shadow_night_tint: Option<[f32; 3]>`：Linear RGB 夜晚阴影色（例如 `Cold Shadow Color [0.9118, 0.7844, 0.7844]`）。
- 当材质为 `Face`（`material_kind = Face`，`FACE_SDF_ENABLED` 生效）且任一 tint 为 `Some` 时：
  1. 按 `AnimeDayNight.weight`（clamp `[0, 1]`）在 day/night tint 间线性插值得到 `shadow_tint`；未设置的一侧按 `[1, 1, 1]` 处理（若只设一侧且另一侧需要同色，请显式同时设置两端）；
  2. 使用原有 `FaceSDF` 阴影因子 `face_shadow`（保留阈值 `s > T`、`FACE_SDF_SOFTNESS = 0.1` 软过渡与水平翻转），计算 `tint_factor = mix([1, 1, 1], shadow_tint, face_shadow)`；
  3. 以 `tint_factor` 取代该 `Face` 的 `ramp_color` 乘到 `base_color`：`diffuse = base_color * tint_factor`（ZZZ 仍再乘 AO）；外部场景/接触阴影的 `FACE_SHADOW_MAX_DARKENING` 底限逻辑（FACE-03）与头发屏幕空间阴影保持原样。
- 双预设（Genshin `ramp_lut` 10 行 / ZZZ 5×5 图集）均按上述规则覆盖 `Face` 的 ramp 颜色；非 `Face` 材质不受影响。
- Uniform 打包（`AnimeMaterialUniform`，bindless 与非 bindless 共用同一 WGSL struct）：`face_shadow_day.rgb` / `face_shadow_night.rgb` 存 Linear RGB，`.w` 为启用标记（`1.0` = 启用，`0.0` = 未设置，未设置时 rgb 填 `[1, 1, 1]`）。`hair_shininess` 与 tints 组成的扩展 uniform 大小 144 字节，对齐满足 16 字节 stride；`hair_shininess` 默认 `16.0`。

### 3.6 ZZZ `Mix1`（绑定到 `packed_map_a`）

| 通道 | 语义 | 取值 / 约定 |
| --- | --- | --- |
| `R` | 着色曲线 ID（`ShadingID`） | `shading_id = clamp(floor(R * 5.0), 0, 4)`；Golden 使用带中心值 `0.1, 0.3, 0.5, 0.7, 0.9` 分别对应 ID 0..4（按公式 `floor(R * 5.0)` 解析） |
| `G` | 金属度（`Metallic`） | `[0, 1]`，用于 `F0 = lerp(0.04, BaseColor, Metallic)` |
| `B` | 高光遮罩（`SpecularMask`） | `[0, 1]`，乘入风格化 GGX 高光项 |
| `A` | 保留 | 必须为 `1.0` |

- ZZZ 辅助贴图：Linear、无有损压缩（Metallic/SpecularMask/ShadingID 需精确解包）。

### 3.7 ZZZ `Mix0`（绑定到 `packed_map_b`，`role = Mix0`）

| 通道 | 语义 | 取值 / 约定 |
| --- | --- | --- |
| `R` | 环境遮蔽 AO（`Mix0.r`） | `[0, 1]`，中性 `1.0`；乘入环境/漫反射贡献 |
| `G` | 粗糙度（`Roughness`） | `[0.04, 1.0]`（生成器保证不小于 `0.04`；着色器仍须钳位下限，防止 GGX 除零） |
| `B` | 复合 MatCap / Emissive 遮罩 | 以 **`0.2`** 为界分段（见下）；必须逐像素精确，任何有损压缩禁止 |
| `A` | MatCap 层选择器 | `layer = min(floor(A * 8.0), matcap_layers - 1)`，`A ∈ [0, 1]`；`matcap_layers` 来自 `config.matcap_layers`（默认 4）；未启用 MatCap 遮罩时忽略 |

`Mix0.B` 分段公式（冻结）：

```text
if B < 0.2:
    MatCapMask  = saturate(B * 5.1)
    EmissiveMask = 0.0
else: // B >= 0.2
    MatCapMask  = 0.0
    EmissiveMask = saturate((B - 0.2) * 1.25)
```

- 边界性质：`B = 0.2` 时两遮罩同时为 `0`（`>=` 分支），无跳变；`B = 0.0` 时 MatCapMask=0；`B = 1.0` 时 EmissiveMask=1.0。
- Golden `zzz_mix0.png` 必须在确定性坐标包含 `B = 50/255`（`≈0.1961 < 0.2`，MatCap 分支）、`B = 51/255`（`= 0.2` 精确边界，Emissive 分支且遮罩为 0）、`B = 52/255`（`≈0.2039 > 0.2`，Emissive 分支）三个像素，供 MAT-05 阈值两侧 CPU/渲染伪影测试；同时至少有一个区域 `A = 96/255`（`≈0.3765`，按公式得到 layer 3）用于 MatCap 层索引测试。Golden 为无压缩 RGBA8，三处 B 值必须逐字节保留。

### 3.8 ZZZ 5×5 曲线图集（绑定到 `ramp_lut`）

- 尺寸与格式：**`256×25` RGBA8**（RGB 为 Ramp 颜色，A=255/1.0），Linear、无 Mipmap、ClampToEdge、无压缩。
- 布局：`5 个 ShadingID × 5 个 level` 共 25 行；`y = 0` 为第一行，自上而下 `row = shading_id * 5 + level`（`shading_id ∈ 0..4`，`level ∈ 0..4`）；行中心 `v_center(row) = (row + 0.5) / 25.0`。
- 列布局：`u ∈ [0, 1]` 为阴影 → 受光渐变；采样 U 同样钳位到 `[0.0, 0.997]`，避免最右列精度黑边。
- `shading_id` 由 `config.material_kind` 与 `Mix1.R` 决定（`Body`/`Hair`/`Metal` 用 `Mix1.R`；`Face` 也可用 `Mix1.R` 选面部曲线），`level` 由 MAT-05 着色实现按材质/光照分层选取（0..4），但图集的行序与尺寸在此冻结，不得改成 5 列转置布局。
- Golden 生成器必须填充全部 25 行，使不同 ID/level 行颜色可区分且每行沿 `u` 单调平滑。

### 3.8.1 `AnimeDayNight` 在 `ZzzHybridPbr` 的适用范围

- ZZZ 的 `256×25` 5×5 Ramp 图集（3.8 节）只包含单一的 5×5 曲线组，**没有独立的夜晚行**。
- 在 `ZzzHybridPbr` 中，`AnimeDayNight.weight` 仅驱动 `Face` 材质的 `face_shadow_day_tint` / `face_shadow_night_tint`（3.5.1 节）之间插值；`Body` / `Hair` / `Metal` 的 Ramp 着色不受 `AnimeDayNight` 影响。
- ZZZ 的全局夜晚色温/压暗应通过 `LogcLutPass` 后处理或切换/替换 `ramp_lut` 贴图实现，不得假设 `AnimeDayNight` 会自动切换 ZZZ Ramp 行。

### 3.9 MatCap Array（绑定到 `matcap_array`）

- 类型：`Texture2DArray<f32>`（Bevy `Image` 以二维数组维度与视图上传；manifest 用 `matcap_arrays` 条目描述层顺序）。Golden 源图：4 张 `64×64` RGBA8 线性 PNG（`textures/matcap/layer_00.png` .. `layer_03.png`），按 manifest 层顺序组装；生产资产可用 KTX2/DDS 数组，仍须满足下表。
- 通道语义：RGB 为 MatCap 明暗/反射颜色乘子（可由 `matcap_tint` 染色），A 必须为 `1.0`；层内容不得为空白或重复（Golden 各层为不同确定性渐变/环纹，与真实游戏 MatCap 无版权关联）。
- 采样约定：视角空间法线 `N_view` 的 `xy * 0.5 + 0.5` 作为 UV（配合资产/材质配置中的 `scale/offset` 取样区域，实现见 MAT-05），层索引来自 `Mix0.A` 公式；Linear、ClampToEdge、无 Mipmap、无压缩；数组各层宽高必须一致。
- 约束：`1 <= matcap_layers <= 8`；`matcap_layers` 大于实际数组层数或为 0 触发 `InvalidConfig`；`GenshinClassic` 材质绑定有效 `matcap_array` 时不设置 `HAS_MATCAP_ARRAY` 且不采样。

### 3.9.1 材质 Alpha 模式（`alpha_mode` / `alpha_multiplier`）

- `AnimeMaterialConfig.alpha_mode: AnimeAlphaMode` 默认 `Opaque`（保持既有不透明行为与 `AlphaMode::Opaque` 像素一致）；`Mask(cutoff)` 启用 `MAY_DISCARD`，在 prepass 与主 pass 中按 `base_color.a * alpha_multiplier < alpha_cutoff` 丢弃片段；`Blend` 使用透明混合并输出 `saturate(base_color.a * alpha_multiplier)`。
- `alpha_multiplier` 默认 `1.0`，用于贴图 alpha 已为 255 但材质需要整体透明度（如 ZZZ `009_目影` 的 0.35 混合）的场景。
- glTF 转换解析 `materials[*].alphaMode`（`OPAQUE`/`MASK`/`BLEND`）与 `alphaCutoff`（默认 `0.5`）并写入转换后材质的 `config.alpha_mode`。

### 3.10 `ChannelSwizzle` 规则

- `ChannelSwizzle { r, g, b, a }` 每个字段取值 `SwizzleChannel::{R, G, B, A, One, Zero}`（定义见 [`architecture.md`](architecture.md) 第 3.4 节）；`One` 输出 `1.0`，`Zero` 输出 `0.0`。
- 仅对 `packed_map_a` 与 `packed_map_b` 生效：采样原始 RGBA → 应用对应 `config.swizzle_packed_map_a` / `swizzle_packed_map_b` → 按第 3.1/3.3~3.7 节语义解包。`base_color`、`normal`、`ramp_lut`、`matcap_array` 不受 swizzle 影响。
- 默认恒等 `ChannelSwizzle::IDENTITY`（`{r:R, g:G, b:B, a:A}`）；Golden 所有材质均为恒等。
- 非恒等 swizzle 用于兼容通道顺序不同的资产（例如把 `packed_map_a` 的 R/B 互换需设置 `{r:B, g:G, b:R, a:A}`）；`FaceSDF` 绑定到 `packed_map_b` 时语义通道仍为 swizzle 后的 `R`（默认 `R` 即源 R）。
- 序列化/诊断：字符串枚举 `"R"|"G"|"B"|"A"|"One"|"Zero"`；非法字符串或缺失字段在 manifest/extras 解析时报 `InvalidConfig`（不得 panic）。

## 4. 色彩空间、Mipmap、寻址模式与压缩硬约束

下表是 `MAT-07` 运行时校验与 `TOOL-01 texture-check` 的**唯一判定表**。`base_color` 使用 sRGB 纹理格式（`is_srgb: true`，如 `Rgba8UnormSrgb`/BC7 sRGB）；其余槽位一律 Linear（`is_srgb: false`，非 sRGB 格式）。`Norm`/`Unorm` 均须为非 sRGB 版本。

| 槽位 / 角色 | 色彩空间 | Mipmap | 寻址模式（U/V，含 W 同理） | 压缩 | 通道 / 位深要求 |
| --- | --- | --- | --- | --- | --- |
| `base_color` | **sRGB 必须** | 允许（推荐开启；Linear 过滤） | 允许 `Repeat` 或 `ClampToEdge`（默认 `Repeat`；禁止 `MirrorRepeat`/`ClampToBorder`） | 允许无压缩，或颜色安全块压缩（BC7 / ETC2 RGBA8 / ASTC 4×4，sRGB 变体）；**禁止 BC1/ETC2 RGB** | 3 或 4 通道（RGBA8/BC7 等）；不透明主体 A=1.0；sRGB |
| `normal` | **Linear 必须** | 允许（推荐开启；Linear 过滤） | 允许 `Repeat` 或 `ClampToEdge` | 允许无压缩，或法线专用压缩（BC5 / ETC2 RG8 / ASTC，Linear 变体）；**禁止 sRGB、禁止颜色压缩格式** | RGB 切线空间法线，A=1.0；解包线性 |
| `packed_map_a`（ILM / Mix1） | **Linear 必须** | 允许（仅无损生成；Linear 过滤） | 允许 `Repeat` 或 `ClampToEdge` | **必须无压缩**（禁止 BC/ETC/ASTC 等任何有损块压缩） | RGBA8（或等价位宽无损）；逐通道精确 |
| `packed_map_b` + `FaceSdf` | **Linear 必须** | **禁止**（`mip_level_count == 1`、不生成 Mipmap、`mipmap_filter` 不参与过滤） | **必须 `ClampToEdge`**（U/V） | **必须无压缩** | **16 位单通道灰度**（PNG color type 0/bit depth 16，加载 `expand_grayscale: false` 得 `R16Unorm`；或等价 16 位/浮点单通道无压缩） |
| `packed_map_b` + `MetalMap` / `HairSpec` / `Mix0` | **Linear 必须** | 允许（仅无损生成；Linear 过滤） | 允许 `Repeat` 或 `ClampToEdge` | **必须无压缩** | RGBA8；`Mix0.B` 阈值附近必须逐像素精确 |
| `ramp_lut`（10 行昼夜 / 5×5 图集） | **Linear 必须** | **禁止** | **必须 `ClampToEdge`**（U/V；W 同） | **必须无压缩** | 尺寸精确：Genshin `256×10`（兼容原版 `256×20` 双行复制格式），ZZZ `256×25`；RGBA8/RGB8（A=1.0 或 3 通道）；无有损压缩 |
| `matcap_array` | **Linear 必须** | **禁止**（数组纹理整体无 Mipmap） | **必须 `ClampToEdge`** | **必须无压缩** | RGBA8 层，各层宽高一致；层数 `1..=8` |

通用判定规则：

- **sRGB 判定**：以运行时 `Image` 纹理格式是否带 sRGB 后缀 / `.meta` `is_srgb` 为准；`base_color` 必须是 sRGB，其他任何槽位出现 sRGB 均为 `ColorSpaceMismatch`。
- **Mipmap 判定**：运行时 `Image` 的 `texture_descriptor.mip_level_count > 1`、加载/资产处理配置会生成额外 Mipmap 层、或 `mipmap_filter != Nearest`（对禁止 Mipmap 的槽位）均视为 `MipmapForbidden`；对禁止 Mipmap 的槽位 `.meta` 必须 `mipmap_filter: Nearest` 且 `lod_max_clamp: 0.0`。
- **寻址判定**：对强制 Clamp 的槽位，采样器 `address_mode_u/v/w` 任一不是 `ClampToEdge` 即 `AddressModeNotClamp`。
- **压缩判定**：金标准/测试可通过纹理格式或 `.meta` 声明判断；禁止压缩槽位出现任何块压缩格式即 `CompressionForbidden`；`base_color` 出现 BC1/ETC2 RGB 同样 `CompressionForbidden`（避免 alpha 与三通道串扰）。
- **通道/位深判定**：`FaceSDF` 必须单通道 16 位（`BitDepthMismatch` 用于位深不是 16，`ChannelCountMismatch` 用于通道数不为 1）；其他槽位通道数不足/异常用 `ChannelCountMismatch`。
- **尺寸判定**：Ramp 尺寸必须匹配预设（Genshin 允许 `256×10` 或 `256×20`，ZZZ 仅 `256×25`，否则 `DimensionMismatch`）；MatCap 各层尺寸必须一致（`DimensionMismatch`）；Golden 贴图尺寸必须匹配第 8 节清单（`DimensionMismatch`）。
- **采样过滤**：所有槽位使用 Linear mag/min 过滤（对禁止 Mipmap 的槽位 min/mag 仍为 Linear，仅 `mipmap_filter` 为 Nearest/lod clamp 0）；生产资产不得使用 Nearest 破坏 Ramp/SDF 平滑性（`MAT-07` 如检测到禁用过滤可报 `InvalidConfig` 或按测试需要明确归入诊断；Golden 全部 Linear/Nearest-mip）。

### 4.1 诊断码与结构（`AssetDiagnosticCode` / `AssetDiagnostic` / `AnimeAssetDiagnosticEvent`）

冻结定义（位于 `src/assets/diagnostics.rs`，类型名由 [`architecture.md`](architecture.md) 冻结）：

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AssetDiagnosticCode {
    ColorSpaceMismatch,
    MipmapForbidden,
    AddressModeNotClamp,
    CompressionForbidden,
    BitDepthMismatch,
    ChannelCountMismatch,
    DimensionMismatch,
    MissingSlot,
    UnsupportedSlotRole,
    UnknownPreset,
    InvalidConfig,
    InvalidSmoothNormal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetDiagnostic {
    pub code: AssetDiagnosticCode,
    pub asset: String,              // manifest 相对路径或资产逻辑路径
    pub slot: Option<AnimeTextureSlot>,
    pub material: Option<String>,   // 材质 id / glTF material 名（如适用）
    pub message: String,
}

#[derive(Event, Clone, Debug, PartialEq, Eq)]
pub struct AnimeAssetDiagnosticEvent {
    pub diagnostic: AssetDiagnostic,
}
```

| 诊断码 | 触发条件（唯一依据见第 4 节表与第 2~3、6~8 节） | `slot` 建议 |
| --- | --- | --- |
| `ColorSpaceMismatch` | `base_color` 非 sRGB；或其余槽位/角色为 sRGB | 对应槽位 |
| `MipmapForbidden` | Ramp / `FaceSDF` / MatCap 存在 Mipmap 或启用 Mipmap 生成/过滤 | 对应槽位 |
| `AddressModeNotClamp` | Ramp / `FaceSDF` / MatCap 的 U/V/W 寻址非 `ClampToEdge` | 对应槽位 |
| `CompressionForbidden` | 禁止压缩槽位使用块压缩；或 `base_color` 使用 BC1/ETC2 RGB | 对应槽位 |
| `BitDepthMismatch` | `FaceSDF` 位深非 16（如 8 位灰度） | `PackedMapB` |
| `ChannelCountMismatch` | `FaceSDF` 非单通道；或纹理通道数不满足槽位要求 | 对应槽位 |
| `DimensionMismatch` | Ramp 尺寸非 `256×10`/`256×25`；MatCap 各层尺寸不一致；Golden 贴图尺寸/清单不符 | 对应槽位 |
| `MissingSlot` | 预设/部位要求的槽位为空或句柄未加载（如 ZZZ `normal`、Face 的 `packed_map_b`、任何材质的 `ramp_lut`） | 缺失槽位 |
| `UnsupportedSlotRole` | `packed_map_b_role` 与预设不兼容，或 Genshin 绑定有效 `matcap_array` | `PackedMapB`/`MatcapArray` |
| `UnknownPreset` | manifest / extras 中预设字符串不是 `"GenshinClassic"` 或 `"ZzzHybridPbr"` | `None` |
| `InvalidConfig` | `matcap_layers` 不在 `1..=8`、`ramp_shadow_range <= 0.003` 或非有限、swizzle/枚举字符串非法、manifest schema 字段缺失/类型错误 | `None` |
| `InvalidSmoothNormal` | `_SMOOTH_NORMAL` 访问器类型/分量类型不符、`xy` 超出 `[0,1]`（含容差）、`w` 非 `0`/`1`、`z != 0`、或解码为非有限/零法线 | `None` |

- MAT-07 必须对每项违规发送 `AnimeAssetDiagnosticEvent` 并 `warn!`/`error!` 输出含 `code`/`asset`/`slot` 的日志；合法 Golden 夹具诊断数为 0；低质量预设（Web Low 不启用 MatCap）不得误报 `MissingSlot`。
- TOOL-01 `texture-check` 使用相同诊断码与退出码约定（合法 0，任一诊断非 0）；其 CLI JSON 输出字段与 `AssetDiagnostic` 对齐（`code`, `asset`, `slot`, `material`, `message`）。

## 5. `.meta` 模板与硬性设置

Golden 贴图每张 PNG 旁边必须有同路径 `.meta` 边车（例如 `assets/fixtures/golden/textures/face_sdf.png.meta`），内容为 Bevy 0.20 的 `ImageLoaderSettings` RON。`.meta` 是规范设置落入 Bevy 资产系统的载体；MAT-07/FND-04 测试既校验 `.meta`，也校验运行时加载后的 `Image` 描述符（以第 4 节表为准）。Bevy 0.20 的 meta 顶层形状为：

```ron
(
    meta_format_version: "1.0",
    asset: Load(
        loader: "bevy_image::image_loader::ImageLoader",
        settings: (
            format: FromExtension,
            texture_format: None,
            is_srgb: false,
            sampler: Descriptor((
                label: None,
                address_mode_u: ClampToEdge,
                address_mode_v: ClampToEdge,
                address_mode_w: ClampToEdge,
                mag_filter: Linear,
                min_filter: Linear,
                mipmap_filter: Nearest,
                lod_min_clamp: 0.0,
                lod_max_clamp: 0.0,
                compare: None,
                anisotropy_clamp: 1,
                border_color: None,
            )),
            asset_usage: "MAIN_WORLD | RENDER_WORLD",
            array_layout: None,
            expand_grayscale: false,
        ),
    ),
)
```

模板使用规则（按槽位替换字段）：

| 模板 | 适用文件/槽位 | `is_srgb` | `mipmap_filter` | `lod_max_clamp` | `address_mode_u/v/w` | `expand_grayscale` | `texture_format` |
| --- | --- | --- | --- | --- | --- | --- | --- |
| **Template A（严格 Clamp/无 Mipmap/Linear/单通道）** | `face_sdf.png`（`FaceSDF`）；`genshin_ramp_10row.png`、`zzz_ramp_5x5.png`（Ramp）；`matcap/layer_*.png`（MatCap 层） | `false` | `Nearest` | `0.0` | 全部 `ClampToEdge` | `face_sdf.png` 用 `false`；Ramp/MatCap 用 `true` | `None`（`expand_grayscale: false` 时 Bevy 0.20 加载为 `R16Unorm`） |
| **Template B（Linear/允许 Mipmap/repeat 或 clamp）** | `normal.png`、`genshin_ilm.png`、`genshin_metal_map.png`、`genshin_hair_spec.png`、`zzz_mix1.png`、`zzz_mix0.png` | `false` | `Linear` | `32.0` | `Repeat`（Golden 统一用 `ClampToEdge`，见下方示例配置）；不得 `MirrorRepeat`/`ClampToBorder` | `true` | `None` |
| **Template C（sRGB/允许 Mipmap）** | `base_color.png` | `true` | `Linear` | `32.0` | `Repeat`（Golden 示例可用 `ClampToEdge`） | `true` | `None` |

- Golden 夹具的 `.meta` 全部采用最保守的无争议值：Template A 的 `ClampToEdge + Nearest-mip + lod_max_clamp 0.0`；Template B 同样可用 `ClampToEdge` 或 `Repeat`（第 4 节均允许），但 manifest 的 `sampler` 字段必须与实际 `.meta` 逐项一致；Template C `is_srgb: true`。`asset_usage` 字段是 Bevy bitflags 序列化值，实现时以 Bevy 0.20 `AssetServer::write_default_loader_meta_file_for_path` 生成的快照为准；MAT-07/FND-04 必须测试 `.meta` 可被 Bevy 0.20 解析且快照与模板一致。若 Bevy 0.20 实际序列化细节与上例有差异，保持第 4 节规范值不变并在 MAT-07/FND-04 中按实际 RON 语法固化（属实现适配，不改规范）。
- 运行时贴图诊断（MAT-07）可从 `Image` 的 `texture_descriptor`、`sampler` 与陪随 `.meta`/manifest 读取上述设置；发现偏离第 4 节表即发送对应诊断码。
- 模板 `.meta` 与说明文件纳入 MAT-07 交付文档/示例资产目录；TOOL-01 `texture-check` 按同一规则读取 `.meta`。

## 6. `_SMOOTH_NORMAL` 切线空间平滑法线编码约定

### 6.1 glTF 属性声明

- 自定义顶点属性名：精确为 **`_SMOOTH_NORMAL`**（含前导下划线，符合 glTF 自定义属性命名）。
- Accessor 类型：**`VEC4`**，`componentType = 5126`（`FLOAT`），`normalized = false`，每个顶点一条，禁止稀疏访问器/交错缺失；被描边标记（`AnimeOutline`）的网格必须提供，Golden 静态与骨骼夹具的所有 primitive 均提供。
- 四分量布局：

| 分量 | 内容 | 合法范围 |
| --- | --- | --- |
| `x` | 切线空间平滑单位法线的八面体编码 U（`[0,1]`） | `[0, 1]`（浮点误差容差 `1e-5`） |
| `y` | 八面体编码 V（`[0,1]`） | `[0, 1]`（容差 `1e-5`） |
| `z` | 保留；必须写 `0.0` | `z == 0.0`（容差 `1e-5`） |
| `w` | 有效性标记：`1.0` = 有效；`0.0` = 无效/需要运行时回退 | `0.0` 或 `1.0`（其余触发 `InvalidSmoothNormal`） |

八面体编码/解码（冻结公式，`sign_oct(x) = if x >= 0.0 { 1.0 } else { -1.0 }`，零按正号）：

```text
encode(n):                         // n 为切线空间单位向量（长度 0 视为非法）
    l1 = abs(n.x) + abs(n.y) + abs(n.z)
    if l1 <= 0.0: InvalidSmoothNormal
    p = (n.x / l1, n.y / l1)
    if n.z < 0.0:
        p = ((1.0 - abs(p.y)) * sign_oct(p.x), (1.0 - abs(p.x)) * sign_oct(p.y))
    stored = (clamp(p.x * 0.5 + 0.5, 0.0, 1.0), clamp(p.y * 0.5 + 0.5, 0.0, 1.0))

decode(xy):
    p = (xy.x * 2.0 - 1.0, xy.y * 2.0 - 1.0)
    z = 1.0 - abs(p.x) - abs(p.y)
    if z < 0.0:
        t  = (1.0 - abs(p.y)) * sign_oct(p.x)
        py = (1.0 - abs(p.x)) * sign_oct(p.y)
        p  = (t, py)
    n = normalize(vec3(p.x, p.y, z))
```

- 往返测试容差：FND-05 读取 `_SMOOTH_NORMAL` 与写入源数据比较 `x/y/z/w` 时按浮点表示误差 `<= 1e-5` 断言（同一 FLOAT 访问器应几乎逐位一致）；解码后的单位法线误差 `<= 1e-4`。

### 6.2 切线空间基与网格约定

- 切线空间基（顶点属性；glTF 标准）：
  - `N = normalize(NORMAL)`；
  - `T = normalize(TANGENT.xyz - N * dot(N, TANGENT.xyz))`（对 `NORMAL` 做 Gram-Schmidt 正交化）；
  - `B = cross(N, T) * sign(TANGENT.w)`（`TANGENT.w` 为 `±1` 手性）。
  - 切线空间平滑法线分量 `n = normalize(vec3(dot(smooth_object, T), dot(smooth_object, B), dot(smooth_object, N)))`。
- 网格必须提供 `NORMAL`、`TANGENT`、`TEXCOORD_0`（面部还需面部 UV0 与 `FaceSDF` 对齐）；未提供 `TANGENT` 时按标准公式由 `TEXCOORD_0` 三角面导数推导切线并正交化；若 `TANGENT` 与 `TEXCOORD_0` 同时缺失，无法建立切线基，运行时按对象空间平滑法线直接用于描边外扩并输出告警 `ANIME_SMOOTH_NORMAL_NO_BASIS`（不改变原始 `NORMAL`，也不崩溃）；若仅有 `_SMOOTH_NORMAL` 但张量非法则报 `InvalidSmoothNormal`。
- **蒙皮/Morph 约定**：`_SMOOTH_NORMAL` 存储在**切线空间**，运行时描边顶点着色器先对 `NORMAL`、`TANGENT` 应用与 `MeshPipeline` 一致的蒙皮/Morph 变换并构建变换后的 TBN，再用它把解码后的切线空间平滑法线变换到世界/视空间外扩。**不得**把平滑法线存进顶点色或 UV 后直接当作世界/对象法线蒙皮（骨骼动画与 Morph 不会自动变换它们）；不得覆写原始 `NORMAL`（高光/法线贴图仍使用原始法线与切线）。

### 6.3 缺失 `_SMOOTH_NORMAL` 时的运行时回退生成（OUT-01）

当网格未提供 `_SMOOTH_NORMAL`（或属性存在但 `w == 0.0`）时，由 `src/assets/smooth_normals.rs` 在加载/准备阶段生成独立平滑法线，规则冻结：

1. **焊接键**：对象空间顶点位置按 `quant = 1e-4` 量化并四舍五入为整数三元组 `(round(x / quant), round(y / quant), round(z / quant))`，同键顶点视为同位置焊接组（对齐硬边法线接缝）。
2. **平均法线**：对每个三角面计算几何法线与面积权重 `area = 0.5 * |cross(p1 - p0, p2 - p0)|`，将 `face_normal * area` 累加到该三角形三个顶点的焊接组；对每个焊接组累加结果归一化。若累加长度近似 0（退化/孤立顶点），回退使用该顶点原始 `NORMAL` 归一化值。
3. **转切线空间**：按 6.2 节为每个顶点构造 TBN，将焊接平滑法线投影到切线空间并归一化，然后以 6.1 节八面体编码写入独立存储（`Mesh` 自定义顶点属性，属性名常量 `SMOOTH_NORMAL_ATTRIBUTE_NAME = "_SMOOTH_NORMAL"`，格式 `Float32x4`），`w = 1.0`。
4. **独立性**：原始 `NORMAL`/`TANGENT` 保持不变；回退生成的平滑法线与有效 `_SMOOTH_NORMAL` 在描边着色器中使用相同解码路径与相同蒙皮/Morph TBN 变换。
5. **确定性**：焊接与求和顺序按顶点索引升序、三角形索引升序固定，保证同一网格重复生成的字节一致；硬边夹具（未提供 `_SMOOTH_NORMAL`）经回退后相邻面共享位置顶点法线一致且单位化。

### 6.4 TOOL-02 Blender 烘焙脚本对齐（`tools/blender/bake_smooth_normals.py`）

- 导出前置步骤：检查网格多边形，**拒绝 N-gon（边数 > 4）并报错退出**；自动确定性三角化（在 Blender 5.2 中以固定参数调用三角化，禁止保留四边形/多边形导出差异）；随后按 6.3 节同一焊接/面积加权规则计算平滑法线并转换到切线空间，按 6.1 节写入 glTF 自定义属性 `_SMOOTH_NORMAL`（`VEC4` FLOAT，`z = 0.0`，`w = 1.0`）。
- 可选 `TexCoord1` 写入模式仅供兼容辅助，**运行时唯一读取 `_SMOOTH_NORMAL`**，不得让下游测试依赖 `TexCoord1`。
- 脚本须附 `tools/blender/README.md` 使用说明与 `tools/blender/headless_selftest.py`（Blender 5.2 headless 运行）；本机无 Blender 5.2 时须在文档与汇报中明确标注“需 Blender 5.2 环境另行验证”。

## 7. glTF `extras` 与 `bevy_skein` 组件约定

### 7.1 材质级 `hoyo_npr` extras（默认 Feature 生效）

glTF `materials[*].extras`（或 manifest 材质条目）使用命名空间 `"hoyo_npr"` 描述材质预设与配置；MAT-02 在默认 Feature 下解析它（无需 `skein`）：

```json
{
  "hoyo_npr": {
    "preset": "GenshinClassic",
    "config": {
      "swizzle_packed_map_a": { "r": "R", "g": "G", "b": "B", "a": "A" },
      "swizzle_packed_map_b": { "r": "R", "g": "G", "b": "B", "a": "A" },
      "packed_map_b_role": "FaceSdf",
      "material_kind": "Face",
      "specular_color": [1.0, 1.0, 1.0],
      "specular_intensity": 1.0,
      "matcap_tint": [1.0, 1.0, 1.0],
      "matcap_layers": 4,
      "ramp_shadow_range": 0.5,
      "hair_shininess": 16.0,
      "face_shadow_day_tint": null,
      "face_shadow_night_tint": null
    }
  }
}
```

- `preset` 只能是 `"GenshinClassic"` 或 `"ZzzHybridPbr"`（`AnimePreset::parse`）；其他字符串报 `UnknownPreset`。
- 末尾三项（`hair_shininess`、`face_shadow_day_tint`、`face_shadow_night_tint`）是向后兼容的可选扩展：冻结的 v1 manifest 仍可省略它们并按默认值 `16.0` / `None` / `None` 补齐（不报缺失字段）；显式提供时须类型合法（`hair_shininess` 为有限数，tint 为 3 个有限数数组或 `null`）。
- `config` 字段名与序列化形态与 `AnimeMaterialConfig`（[`architecture.md`](architecture.md) 第 3.4 节）完全一致；缺省字段可省略（按 `Default` 补齐，manifest 中为完整展开）；未知字段/非法枚举值报 `InvalidConfig`。
- 优先级（冲突时）：manifest 显式材质条目 > glTF 材质 `extras.hoyo_npr` >（`skein` Feature 下）材质扩展组件；同一材质出现彼此矛盾的显式来源时以更高优先级为准并记录告警/`InvalidConfig` 诊断（若字段非法）。

### 7.2 节点/网格 `extras.skein`（`skein` Feature，`bevy_skein = 0.7.0`）

`bevy_skein 0.7.0` 从节点（实体）`extras["skein"]` 读取**数组**，数组元素形如 `{ "<反射类型路径>": { 字段... } }`，并在场景生成时通过 `ReflectDeserializer` 实例化组件注入实体。仓库冻结以下写法：

```json
{
  "skein": [
    {
      "bevy_hoyo_npr::components::AnimeOutline": {}
    },
    {
      "bevy_hoyo_npr::components::AnimeOutlineSettings": {
        "enabled": true,
        "width": 1.0,
        "depth_min": 0.25,
        "depth_max": 40.0,
        "vertex_color_weight": "Auto",
        "z_bias": 0.0005
      }
    },
    {
      "bevy_hoyo_npr::components::AnimeHairPart": {}
    }
  ]
}
```

- 标记型单元结构体（`AnimeOutline`、`AnimeEyebrowOverlay`、`AnimeHairPart`、`AnimeHairShadowProxy`、`AnimeHeadBoneTag`）序列化为 `{}`；字段结构体 `AnimeOutlineSettings` 字段名使用 Rust 字段名 snake_case，枚举 `vertex_color_weight` 取 `"Auto" | "VertexColorAlpha" | "VertexColorRed"`。`skein` 注册的类型路径冻结如下（均为 `bevy_hoyo_npr::components::` 下的完整路径）：
  - `bevy_hoyo_npr::components::AnimeOutline`
  - `bevy_hoyo_npr::components::AnimeEyebrowOverlay`
  - `bevy_hoyo_npr::components::AnimeHairPart`
  - `bevy_hoyo_npr::components::AnimeHairShadowProxy`
  - `bevy_hoyo_npr::components::AnimeHeadBoneTag`
  - `bevy_hoyo_npr::components::AnimeOutlineSettings`
- `HeadDirectionTracker` 含 `Entity` 引用，**不得**写入 glTF extras；glTF 中在头骨节点挂 `AnimeHeadBoneTag`，运行时 `AnimeRigSyncPlugin` 解析后代/同层级中的该标记实体并自动插入 `HeadDirectionTracker { head_bone }`。
- 网格/材质级扩展：`bevy_skein 0.7.0` 通过 glTF 扩展 `"BEVY_skein": { "components": [ { "<type_path>": { ... } } ] }` 读取网格/材质组件；本仓库允许用它注入 `AnimeMaterialPreset`（或节点上不存在的材质级组件），格式为：

```json
{
  "extensions": {
    "BEVY_skein": {
      "components": [
        {
          "bevy_hoyo_npr::components::AnimeMaterialPreset": {
            "preset": "ZzzHybridPbr",
            "config": {
              "swizzle_packed_map_a": { "r": "R", "g": "G", "b": "B", "a": "A" },
              "swizzle_packed_map_b": { "r": "R", "g": "G", "b": "B", "a": "A" },
              "packed_map_b_role": "Mix0",
              "material_kind": "Body",
              "specular_color": [1.0, 1.0, 1.0],
              "specular_intensity": 1.0,
              "matcap_tint": [1.0, 1.0, 1.0],
              "matcap_layers": 4,
              "ramp_shadow_range": 0.5
            }
          }
        }
      ]
    }
  }
}
```

- **默认 Feature 不安装 `SkeinPlugin`**，不启用 BRP 端点，也不解析 `extras.skein` 为 ECS 组件；仅 `--features skein` 时由 `AnimeAssetPlugin`/`AnimeCharacterPlugin` 安装 `SkeinPlugin` 与扩展处理器。所有 `skein` 可实例化组件在默认 Feature 下也必须完成 `Reflect` + `#[reflect(Component)]` 注册（TOOL-03 完整性单测断言），否则 `skein` 运行时会 panic。
- Golden 夹具中示例约定（供 FND-04/FND-05/MAT-02 对齐）：
  - `character.gltf` 节点 `Head` 挂 `AnimeHeadBoneTag`；`Hair` 节点挂 `AnimeHairPart` + `AnimeOutline` + `AnimeOutlineSettings`；`Body`/`Face`/`Metal` 节点挂 `AnimeOutline`；`rigged_morph.gltf` 额外提供 `Eyes` 节点/primitive 挂 `AnimeEyebrowOverlay` 供 skeleton/FACE 测试。
  - 上述节点 extras 在实际 glTF node 的 `extras` 对象中；与 manifest 的材质条目共同构成 Golden 的自动加载契约。

## 8. Golden Reference Asset 夹具目录契约（`assets/fixtures/golden/`）

Golden 夹具是**自制、合成、小体积、可确定性重建**的静态参考资产，FND-04 创建静态部分，FND-05 在同一目录扩展骨骼/蒙皮与 Morph 夹具；MAT-02/MAT-07 以本目录为合法基准。目录结构冻结如下（`*.png.meta` 表示每张 PNG 都有同路径 `.meta` 边车，见第 5 节）：

```text
assets/fixtures/golden/
├── README.md                          # 夹具说明（许可、生成方式、文件清单；不替代本规范）
├── manifest.json                      # schema v1，见第 9 节
├── meshes/
│   ├── character.gltf                 # FND-04 静态：4 个 primitive：body / face / hair / metal
│   ├── character.bin                  # FND-04 静态二进制缓冲
│   ├── rigged_morph.gltf              # FND-05 骨骼蒙皮 + Morph + extras + _SMOOTH_NORMAL
│   └── rigged_morph.bin               # FND-05 二进制缓冲
└── textures/
    ├── base_color.png (+ .png.meta)              # 64×64 RGBA8 sRGB
    ├── normal.png (+ .png.meta)                  # 64×64 RGBA8 Linear
    ├── genshin_ilm.png (+ .png.meta)             # 64×64 RGBA8 Linear（ILM）
    ├── genshin_metal_map.png (+ .png.meta)       # 64×64 RGBA8 Linear（MetalMap）
    ├── genshin_hair_spec.png (+ .png.meta)       # 64×64 RGBA8 Linear（HairSpec）
    ├── face_sdf.png (+ .png.meta)                # 64×64 16 位单通道灰度 Linear（FaceSDF）
    ├── genshin_ramp_10row.png (+ .png.meta)      # 256×10 RGBA8 Linear（Genshin Ramp）
    ├── zzz_mix1.png (+ .png.meta)                # 64×64 RGBA8 Linear（Mix1）
    ├── zzz_mix0.png (+ .png.meta)                # 64×64 RGBA8 Linear（Mix0，含 0.2 阈值像素）
    ├── zzz_ramp_5x5.png (+ .png.meta)            # 256×25 RGBA8 Linear（ZZZ 5×5 图集）
    └── matcap/
        ├── layer_00.png (+ .png.meta)            # 64×64 RGBA8 Linear
        ├── layer_01.png (+ .png.meta)            # 64×64 RGBA8 Linear
        ├── layer_02.png (+ .png.meta)            # 64×64 RGBA8 Linear
        └── layer_03.png (+ .png.meta)            # 64×64 RGBA8 Linear
```

- 所有 PNG 无代表时间戳的 `tIME`/`tEXt` 等非必要 chunk（仅 `IHDR`/`IDAT`/`IEND` 与必要 `sRGB`/`gAMA`？为确定性，冻结为**不写**辅助 chunk；色彩空间由 `.meta`/manifest 指定，不从 PNG 元数据推断）。
- 所有 `.png.meta` 设置必须满足第 4/5 节：`base_color` sRGB；其余 Linear；`face_sdf`、两个 Ramp、MatCap 层严格 Clamp + 无 Mipmap + 无压缩；`genshin_ilm`/`zzz_mix1`/`zzz_mix0`/`genshin_metal_map`/`genshin_hair_spec`/`normal` 无压缩；Golden 尺寸与上表一致。
- `character.gltf`（FND-04）：
  - 4 个 primitive/材质名：`body`、`face`、`hair`、`metal`；节点名至少包含 `GoldenCharacter`、`Body`、`Face`、`Hair`、`Metal`、`Head`（`Head` 挂 `AnimeHeadBoneTag`）；
  - 顶点属性完整集合：`POSITION`、`NORMAL`、`TANGENT`、`TEXCOORD_0`、`COLOR_0`、`_SMOOTH_NORMAL`；`COLOR_0` 为 RGBA 顶点色（Genshin 阴影权重用 `R`，Genshin 描边权重用 `A`，ZZZ 描边权重用 `R`），几体为极简确定性三角形/四边形集合（每 primitive 建议 ≤ 24 顶点）；
  - `_SMOOTH_NORMAL` 由生成器按第 6 节编码写入（`z=0, w=1`），覆盖平滑/硬边混合示例；
  - 材质为 glTF 占位 PBR 材质（仅用于占位与 `source_material` 匹配），实际材质由 manifest 的 8 个条目映射转换；
  - 节点 extras 按 7.2 节示例注入（`skein` 数组；默认 Feature 忽略但数据保留）。
- `rigged_morph.gltf`（FND-05，W2 扩展）：
  - 2 骨骼 skin（`Root`、`Head`；`AnimeHeadBoneTag` 在 `Head` 节点），`JOINTS_0`/`WEIGHTS_0` 合法且和为 1；
  - 至少 1 个 Morph Target（建议命名 `puff`，作用于 `face` 的 `POSITION` 产生可断言位移）；
  - primitive 含 `body`、`face`、`eyes`、`hair`；`eyes` 节点/primitive 挂 `AnimeEyebrowOverlay`，`hair` 挂 `AnimeHairPart`，`Body`/`Face` 挂 `AnimeOutline`；
  - 顶点属性包含 `_SMOOTH_NORMAL`（FND-05 测试断言读取值与写入值一致，容差 `1e-5`；切换骨骼姿态或 morph 权重后变形结果按预期变化，无 wgpu validation error）；
  - manifest 增加 mesh 条目 `golden_rigged_morph`（见第 9 节）。
- 夹具自测与确定性：FND-04/FND-05 必须提供可重复运行的生成器（可放在 `tests/` 下的 Rust 测试辅助/生成函数或仓库内 Rust 工具，但不得依赖 `refs/`、Python 或 Blender），测试重新生成并与已提交文件做字节级/像素级与 SHA-256 校验；任何改动必须同步更新 manifest 的 `sha256` 与尺寸字段。

## 9. Golden manifest schema v1 与程序化生成约束

### 9.1 顶层 schema

`assets/fixtures/golden/manifest.json` 为 UTF-8 JSON（建议 2 空格缩进，键顺序固定），顶层键固定：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `schema_version` | 整数 | 必须为 `1` |
| `fixture_id` | 字符串 | 必须为 `"golden"` |
| `generator` | 字符串 | 必须为 `"bevy_hoyo_npr.golden_fixture.v1"` |
| `seed` | 整数 | 必须为 `1196379204`（`0x474F4C44`，ASCII `"GOLD"`） |
| `meshes` | 数组 | FND-04 `golden_static`；FND-05 追加 `golden_rigged_morph` |
| `textures` | 数组 | 第 8 节全部 PNG 纹理条目（matcap 层也逐张列出） |
| `matcap_arrays` | 数组 | `zzz_matcap`（4 层） |
| `materials` | 数组 | 8 个材质条目：Genshin/ZZZ × `Body`/`Face`/`Hair`/`Metal` |

### 9.2 条目字段

**`textures[]`**：

| 字段 | 类型/取值 | 说明 |
| --- | --- | --- |
| `id` | 字符串 | 稳定 id（`base_color`、`normal`、`genshin_ilm`、`genshin_metal_map`、`genshin_hair_spec`、`face_sdf`、`genshin_ramp_10row`、`zzz_mix1`、`zzz_mix0`、`zzz_ramp_5x5`、`matcap_layer_00`..`matcap_layer_03`） |
| `path` | 字符串 | 相对 `assets/fixtures/golden/` 的 POSIX 路径（如 `textures/face_sdf.png`、`textures/matcap/layer_00.png`）；禁止绝对路径与 `..` |
| `role` | 枚举字符串 | `base_color` / `normal` / `genshin_ilm` / `genshin_metal_map` / `genshin_hair_spec` / `face_sdf` / `genshin_ramp_10row` / `zzz_mix1` / `zzz_mix0` / `zzz_ramp_5x5` / `matcap_layer` |
| `width`, `height` | 整数 | 与第 8 节清单一致 |
| `png` | 对象 | `{ "color_type": "rgba8" | "gray16", "bit_depth": 8 | 16, "channels": 4 | 1 }`；`base_color`/`normal`/packed 为 `rgba8`，`face_sdf` 为 `gray16` |
| `color_space` | `"srgb"` 或 `"linear"` | 仅 `base_color` 为 `"srgb"`，其余 `"linear"` |
| `sampler` | 对象 | `{ "address_u": "clamp_to_edge" | "repeat", "address_v": ..., "mag_filter": "linear", "min_filter": "linear", "mipmap_filter": "nearest" | "linear" }`；与 `.meta` 一致；`face_sdf`/Ramp/MatCap 必须 `clamp_to_edge` + `mipmap_filter: "nearest"` |
| `mipmaps` | 布尔 | 必须为 `false`（PNG 本身无 Mipmap；Golden 所有槽位的 `.meta` 也不生成额外层，因而统一 `false`；生产资产 `base_color`/packed 可有 Mipmap，但不在 Golden manifest 中出现） |
| `compression` | 字符串 | 必须为 `"none"` |
| `sha256` | 字符串 | 该 PNG 文件字节的 SHA-256（小写十六进制，64 字符） |

**`matcap_arrays[]`**：

```json
{
  "id": "zzz_matcap",
  "layers": ["matcap_layer_00", "matcap_layer_01", "matcap_layer_02", "matcap_layer_03"],
  "width": 64,
  "height": 64,
  "color_space": "linear",
  "sampler": {
    "address_u": "clamp_to_edge",
    "address_v": "clamp_to_edge",
    "mag_filter": "linear",
    "min_filter": "linear",
    "mipmap_filter": "nearest"
  },
  "mipmaps": false,
  "compression": "none"
}
```

**`meshes[]`**：

```json
{
  "id": "golden_static",
  "path": "meshes/character.gltf",
  "attributes": ["POSITION", "NORMAL", "TANGENT", "TEXCOORD_0", "COLOR_0", "_SMOOTH_NORMAL"],
  "primitives": ["body", "face", "hair", "metal"],
  "features": []
}
```

- FND-05 追加：`{ "id": "golden_rigged_morph", "path": "meshes/rigged_morph.gltf", "attributes": ["POSITION","NORMAL","TANGENT","TEXCOORD_0","COLOR_0","_SMOOTH_NORMAL","JOINTS_0","WEIGHTS_0"], "primitives": ["body","face","eyes","hair"], "features": ["skin","morph"] }`。
- `attributes` 必须包含 `_SMOOTH_NORMAL`；`features` 取值 `[]`（静态）、`["skin","morph"]`（骨骼/Morph 夹具），不得出现其他值。

**`materials[]`**：

```json
{
  "id": "genshin_face",
  "source_material": "face",
  "preset": "GenshinClassic",
  "slots": {
    "base_color": "base_color",
    "normal": "normal",
    "packed_map_a": "genshin_ilm",
    "packed_map_b": "face_sdf",
    "ramp_lut": "genshin_ramp_10row",
    "matcap_array": null
  },
  "config": {
    "swizzle_packed_map_a": { "r": "R", "g": "G", "b": "B", "a": "A" },
    "swizzle_packed_map_b": { "r": "R", "g": "G", "b": "B", "a": "A" },
    "packed_map_b_role": "FaceSdf",
    "material_kind": "Face",
    "specular_color": [1.0, 1.0, 1.0],
    "specular_intensity": 1.0,
    "matcap_tint": [1.0, 1.0, 1.0],
    "matcap_layers": 4,
    "ramp_shadow_range": 0.5
  }
}
```

- `id` 固定 8 个：`genshin_body`、`genshin_face`、`genshin_hair`、`genshin_metal`、`zzz_body`、`zzz_face`、`zzz_hair`、`zzz_metal`；`source_material` 对应 glTF material 名（`body`/`face`/`hair`/`metal`）；`preset` 为 `"GenshinClassic"` 或 `"ZzzHybridPbr"`。
- `slots` 的 6 个键固定为 `base_color`、`normal`、`packed_map_a`、`packed_map_b`、`ramp_lut`、`matcap_array`，值为对应 `textures[].id` / `matcap_arrays[].id` 或 `null`；不得引用不存在的 id，且非空引用必须满足第 2 节必需性（缺失触发 `MissingSlot`）。
- `config` 的键/枚举字符串与 `AnimeMaterialConfig` 序列化完全一致（[`architecture.md`](architecture.md) 第 3.4 节与本文第 7.1 节）；`packed_map_b_role`、`material_kind` 必须显式写出（不得为 `Auto`；`zzz_body` 等使用 `Mix0`，`genshin_body` 使用 `Unused` + `packed_map_b: null`，`zzz_face`/`genshin_face` 使用 `FaceSdf`，`genshin_hair` 使用 `HairSpec`，`genshin_metal` 使用 `MetalMap`，`zzz_hair`/`zzz_metal` 使用 `Mix0`；`zzz_*` 的 `matcap_array` 为 `"zzz_matcap"`，`zzz_face` 可为 `null`，`genshin_*` 为 `null`）。
- 槽位素材分配：`zzz_*` 的 `packed_map_a = "zzz_mix1"`、`ramp_lut = "zzz_ramp_5x5"`；`genshin_*` 的 `packed_map_a = "genshin_ilm"`、`ramp_lut = "genshin_ramp_10row"`；`normal` 均绑定 `"normal"`；`base_color` 均绑定 `"base_color"`。

### 9.3 程序化生成约束（FND-04 / FND-05）

1. **无外部输入**：生成器只使用源码内常量、固定种子 `1196379204` 与确定性算法；不读取 `refs/`、不访问网络、不依赖时间/OS 随机数/环境变量（除输出路径外）；不引入任何第三方图片/网格。
2. **确定性 PRNG**：必须使用实现内固定算法（建议 xorshift32/PCG 等纯整数算法，种子固定为 `1196379204`），并在生成器/README 记录；同一提交、同一工具链下重复生成必须得到**逐字节一致**的 PNG/glTF/bin、manifest 与 SHA-256。
3. **确定性 PNG 编码**：固定压缩级别/过滤器/扫描方式；不写 `tIME`、`tEXt`、`iTXt`、`zTXt`、`pHYs` 等非必要 chunk；文件仅含 `IHDR`、`IDAT`、`IEND`（必要时 `PLTE` 不用于 RGBA/gray16）；灰度 16 位图像为大端像素序（PNG 标准）。
4. **精确注入特征像素**：生成的纹理必须包含第 3 节要求的可断言像素/区域（尤其是 `zzz_mix0.png` 的 `B = 50/255, 51/255, 52/255`、`A = 96/255`；`face_sdf.png` 的 0 与 65535 极值；Ramp 行间可区分且单调；MatCap 4 层互异）；同时在 `README.md` 与测试中记录已知坐标/期望值，供 FND-05/MAT-05/MAT-08 引用。
5. **glTF 确定性**：glTF JSON 固定键顺序/缩进，不含时间戳或本机绝对路径；`.bin` 采用小端固定布局；索引/顶点顺序确定；法线/切线/`_SMOOTH_NORMAL`/权重由确定性公式生成并在测试中按第 6 节校验。
6. **体积预算**：每张 PNG ≤ 16 KiB；`textures/` 总 PNG（含 `.meta`）≤ 256 KiB；`meshes/` 总大小（gltf+bin）≤ 256 KiB；整个 `assets/fixtures/golden/` 不含不在仓库中的临时产物，提交总量 ≤ 512 KiB。
7. **测试要求（FND-04/FND-05）**：CPU 测试校验每个清单文件存在、尺寸/通道/位深/色彩空间/寻址/Mipmap/压缩符合第 4/8 节、`.meta` 与 manifest `sha256` 一致、可重新生成并通过 SHA-256/字节比较；不修改 `README.md`（根 `README.md` 由 W1 独占，FND-04 不得触碰）。涉及离屏/GPU 的加载验证由 `.\scripts\check.ps1 -Gpu` 覆盖，若本机无 GPU 须标注“需另行验证”。

## 10. 与下游 Issue 的对齐清单

- **FND-04（`#9`）**：交付第 8 节静态 Golden 目录（`character.gltf/.bin`、全部 PNG + `.meta`、`manifest.json`、`README.md`）；满足第 9.3 节生成与测试约束；材质条目 8 个；`face_sdf`/Ramp/MatCap 严格按第 4/5 节；不修改根 `README.md`。
- **FND-05（`#10`）**：交付 `rigged_morph.gltf/.bin`（skin + morph + `_SMOOTH_NORMAL` + extras）；manifest 增加 `golden_rigged_morph`；测试切换骨骼姿态/morph 权重产生预期变化、`_SMOOTH_NORMAL` 读取值与写入值一致（容差 `1e-5`）、无 wgpu validation error；GPU 相关部分按 `-Gpu` 档或另行验证标注。
- **MAT-02（`#14`）**：解析 `manifest.json` 与 glTF 材质 `extras.hoyo_npr`（默认 Feature）自动生成 8 个双预设材质（`GenshinClassic` 与 `ZzzHybridPbr`）；错误预设/缺失贴图分别给出 `UnknownPreset`/`MissingSlot` 诊断；`--features skein` 下用第 7.2 节 extras 实例化组件（`AnimeOutlineSettings`、`AnimeOutline`、`AnimeHairPart`、`AnimeEyebrowOverlay`、`AnimeHeadBoneTag` 等）且默认 Feature 无 BRP 副作用；`_SMOOTH_NORMAL` 注册为自定义顶点属性。
- **MAT-07（`#19`）**：运行时加载校验以第 4 节表与 `.meta`/manifest 为唯一规则；单测构造错误 sRGB/Mipmap/压缩/寻址/位深/通道/尺寸/缺失槽位/非法预设/非法配置/非法平滑法线夹具，断言对应诊断码触发；合法 Golden 夹具诊断数为 0；`.meta` 模板与说明纳入文档/示例资产目录。
- **TOOL-01（`#32`）**：`texture-check` 与 `texture-pack`/`sdf-build` 使用同一规范表与诊断码；合法输入退出 0、非法输入退出非 0；不依赖 Python/Blender，不改根 `Cargo.toml`/`Cargo.lock`；面部 SDF 输出为第 3.5 节定义的 16 位单通道灰度 PNG。
- **TOOL-02（`#33`）**：`tools/blender/bake_smooth_normals.py` 的三角化/N-gon 检查/焊接/切线空间/八面体编码与 `src/assets/smooth_normals.rs` 完全一致（第 6 节）；文档与自测脚本齐全；本机无 Blender 5.2 时明确标注“需另行验证”。
- **OUT-01（`#21`）**：`_SMOOTH_NORMAL` 属性读取与缺失回退（第 6.3 节）端到端一致，回退生成的平滑法线独立于原始 `NORMAL` 存储并单位化，硬边网格调试渲染无裂缝。
- **MAT-04/MAT-05（`#16`/`#17`）**：着色公式使用第 3 节冻结的通道语义、Ramp 行/列布局与 `Mix0.B` `0.2` 分段阈值；不得自行改变通道顺序或 Ramp 行布局（需调整时先修订本规范）。

## 11. 提交前核对清单（合规）

1. 暂存区零 `refs/`、零 `*.blend`、零 `tests/output/`、零 `screenshots/`、零临时文件；Golden 目录全部为自制程序化产物并带 manifest SHA-256。
2. 无任何游戏原始资产、GPL 代码/着色器图/模型/贴图复制；新增资产生成器/脚本与仓库 `MIT OR Apache-2.0` 许可一致。
3. 文档/代码命名统一为 `bevy_hoyo_npr`、`hoyo-npr-tools` 与 [`architecture.md`](architecture.md) 冻结的类型/路径，不混用历史名称。
4. 本机缺失环境（GPU、Blender 5.2、Web/Mobile/Metal）时，在对应 Issue 收尾评论与汇报中逐项写明“需另行验证”，不得虚报通过。
