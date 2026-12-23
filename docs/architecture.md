# 架构 ADR：`bevy_hoyo_npr` 模块边界与冻结接口

状态：**已冻结（FND-02）**，M0–M4 已全部落地；最终验证状态与已知限制见第 10 节及 [`release_checklist.md`](release_checklist.md)。所属 Epic：`#1`。配套资产规范见 [`asset_spec.md`](asset_spec.md)，背景方案见 [`plan.md`](plan.md)。

本文是后续所有实现 Issue 的唯一架构依据。凡本文冻结的类型名、字段名、枚举变体、组件名、渲染阶段顺序、Feature 语义与文件路径，后续 Issue **不得自行改名、增删或另造同义词**；确需变更时，先提出新 ADR/Issue 并经负责人评审，同时在受影响文档中显式标注冲突（参见 [`agents/domain.md`](agents/domain.md)）。

## 1. 命名、版本与环境硬约束

| 项 | 冻结值 | 备注 |
| --- | --- | --- |
| 根库 crate | `bevy_hoyo_npr` | 见根目录 `Cargo.toml` |
| 离线 CLI crate / 命令名 | `hoyo-npr-tools` | `crates/hoyo-npr-tools`，不得写成别名 |
| 引擎版本 | `bevy = "=0.20.1"` | `src/lib.rs::ENGINE_VERSION == "0.20.1"`，禁止升级或放宽 |
| Rust 工具链 | edition 2024，MSRV `1.97.1` | 见根 `Cargo.toml` |
| 许可 | `MIT OR Apache-2.0` | 仅 MIT 或 Apache 之一亦可，双许可并存 |
| 普通依赖树 | 不得出现 `bevy_winit`、`bevy_audio`、`bevy_ui` | 根 `bevy` 保持 `default-features = false` |
| 可选 Feature | 仅 `default`（空）、`skein`、`dev` | 定义见第 7 节 |
| 本地参考目录 | `refs/` | 已列入 `.gitignore`，**绝不入库** |
| 着色器验证依赖 | `wesl = 0.6.0`（`naga-ext`）+ `naga = 30.0.2`（`wgsl-in`） | 仅 dev-dependencies |

后续 Issue 引用本仓库术语时，唯一名称为 `bevy_hoyo_npr` 与 `hoyo-npr-tools`，不得混用其他历史或社区项目名称。

## 2. Crate 与模块所有权

### 2.1 根库 `bevy_hoyo_npr`

所有公开类型均从 crate root re-export（例如 `bevy_hoyo_npr::AnimeCharacterMaterial`）；同时保留下列模块路径供深路径导入。`src/lib.rs` 保持 `pub mod` + `pub use` 结构，`ENGINE_VERSION` 为不可变常量。

| 路径 | 所有权 / 目标文件 | 公开 API 与职责 | 主要落地 Issue |
| --- | --- | --- | --- |
| `src/lib.rs` | 根入口 | `ENGINE_VERSION`、模块声明与 root re-export、嵌入 WESL 资产注册 | FND-01 |
| `src/plugin.rs` | 插件组合根 | `AnimeCharacterPlugin`（唯一总入口，`Default`）；注册 Reflect 类型；装配下列子插件；按 Feature 装配 `src/dev/` 或 `skein` | FND-01 / MAT-02 / TOOL-03 |
| `src/preset.rs` | 预设与管线位 | `AnimePreset`、`AnimePresetKey`；预设与 key 的常量、字符串标识、互斥规则 | FND-01 / FND-02 |
| `src/components.rs` | ECS 组件 | `AnimeOutline`、`AnimeOutlineSettings`、`AnimeEyebrowOverlay`、`AnimeHairPart`、`AnimeHairShadowProxy`、`AnimeHeadBoneTag`、`HeadDirectionTracker`、`AnimeMaterialPreset`（全部实现 `Component + Reflect + #[reflect(Component)] + Default + Clone + Debug`） | FND-02 / MAT-02 / MAT-06 / FACE-01 / FACE-02 |
| `src/config.rs` | 配置与渲染枚举 | `SwizzleChannel`、`ChannelSwizzle`、`PackedMapBRole`、`AnimeMaterialKind`、`AnimeMaterialConfig`、`AnimeTextureSlot`、`AnimeOutlineWeightChannel`、`AnimeCameraPreset`、`AnimeQualityPreset`、`AnimeDayNight` | FND-02 / MAT-01 / OUT-02 / PERF-02 |
| `src/assets/` | 资产加载与校验 | `src/assets/mod.rs`（`AnimeAssetPlugin`）；`src/assets/gltf.rs`（glTF 扫描、自定义顶点属性注册、材质转换、`hoyo_npr`/`skein` extras）；`src/assets/smooth_normals.rs`（`_SMOOTH_NORMAL` 烘焙与运行时回退）；`src/assets/diagnostics.rs`（`AssetDiagnosticCode`、`AssetDiagnostic`、`AnimeAssetDiagnosticEvent`、贴图规范校验）；`src/assets/manifest.rs`（Golden manifest schema v1 解析） | MAT-02 / MAT-07 / OUT-01 |
| `src/material/` | 主材质与着色 | `src/material/mod.rs`（`AnimeMaterialPlugin`、re-export）；`src/material/anime_material.rs`（`AnimeCharacterMaterial`、`AsBindGroup` 6 槽、`AnimeMaterialUniform`、`Material` 实现与 `specialize`）；`src/material/key.rs`（`AnimeMaterialKey` + `#[bind_group_data(AnimeMaterialKey)]`）；`src/material/shading_ref.rs`（MAT-03 Rust CPU 参考） | MAT-01 / MAT-03 / MAT-04 / MAT-05 / MAT-06 |
| `src/outline/` | 描边与边缘光 | `src/outline/mod.rs`（`AnimeOutlinePlugin`、`AnimeRenderSet` 排序集合）；`src/outline/phase.rs`（`AnimeOutlinePhase`、Extract/Queue/Prepare/Draw、共享主 Pass 深度、`Face::Front`）；`src/outline/edge_light.rs`（`AnimeCameraPreset` 应用、MSAA 冲突诊断、屏幕空间深度边缘光 CPU 参考） | OUT-02 / OUT-03 / OUT-04 |
| `src/face/` | 面部进阶特性 | `src/face/mod.rs`（`AnimeFacePlugin`）；`src/face/rig.rs`（`AnimeRigSyncPlugin`、`AnimeFaceUniform`、头骨提取）；`src/face/eyebrow_overlay.rs`（`EyebrowOverlayPass`）；`src/face/stencil.rs`（`StencilSupport` 能力探测与格式回退）；`src/face/hair_shadow.rs`（`HairMaskPass`、`AnimeHairShadowProxy` 代理 Pass）；`src/face/contact_shadow.rs`（ContactShadows 接入与面部自阴影屏蔽）；`src/face/posm.rs`（`CharacterCloseupShadowPlugin`） | MAT-06 / FACE-01 / FACE-02 / FACE-03 / FACE-04 |
| `src/post/` | 后处理 | `src/post/mod.rs`（`AnimePostProcessPlugin`）；`src/post/logc_lut.rs`（`AnimeLogcLutMaterial`、`LogcLutPass`、LogC/LUT CPU 参考） | POST-01 |
| `src/shaders/` | 嵌入式 WESL | 根着色器与 `common/` 模块，路径约定见第 8 节 | MAT-03~06 / OUT-02~04 / FACE-01~02 / POST-01 |
| `src/dev/` | 开发调试（仅 `dev`） | `src/dev/mod.rs`、`src/dev/lookdev.rs`（Look-Dev 面板：虚拟太阳、昼夜 Ramp、单通道隔离、热重载）；未启用 `dev` 时不参与编译 | TOOL-03 |
| `crates/hoyo-npr-tools/` | 离线工具 crate | `src/main.rs`（clap CLI）、`src/lib.rs`（库 API）、`src/sdf.rs`（16 位 SDF 合成）、`src/texture.rs`（校验/打包/重映射）。既有 `info`、`inspect-png` 子命令保留 | FND-01 / TOOL-01 |
| `tools/blender/` | 可选 Blender 脚本 | `bake_smooth_normals.py`、`README.md`、`headless_selftest.py`（Blender 5.2 headless 自测；本机无 Blender 时须标注“需另行验证”） | TOOL-02 |
| `assets/fixtures/golden/` | 合成 Golden 夹具 | 目录结构、manifest 与生成约束见 [`asset_spec.md`](asset_spec.md) 第 8~10 节 | FND-04 / FND-05 |
| `tests/wesl_compile.rs` | WESL 编译验证 | 使用 `wesl 0.6.0` + `naga 30.0.2` 做无 GPU 编译校验，见第 7.2 节 | FND-06 |
| `examples/` | 集成示例 | `smoke.rs`、`dual_preset.rs`（M1）、`outline_lab.rs`（M2）、`face_lab.rs`（M3）、`quality_tiers.rs`（M4）、`lookdev.rs`（`dev`，M4）、`gen_golden_fixtures.rs`（Golden 再生）；前三个渲染示例文件名冻结 | MAT-08 / OUT-05 / FACE-05 / PERF-02 / TOOL-03 |

### 2.2 公共 API 与插件入口

- **唯一总插件**：`AnimeCharacterPlugin`（`src/plugin.rs`，`#[derive(Default)]`）。示例与测试只需 `app.add_plugins(AnimeCharacterPlugin)`；内部自动装配：
  - `AnimeAssetPlugin`（`src/assets/`）
  - `AnimeRigSyncPlugin`（`src/face/rig.rs`）
  - `AnimeMaterialPlugin`（`src/material/`）
  - `AnimeOutlinePlugin`（`src/outline/`）
  - `AnimeFacePlugin`（`src/face/`）
  - `AnimePostProcessPlugin`（`src/post/`）
- 上述子插件均为公开类型并 re-export，允许高级用户按需单独添加；但默认入口必须保持 `AnimeCharacterPlugin` 可用，且只注册一次类型/系统/资产。
- `AnimeCharacterPlugin` 在 `MinimalPlugins` 下必须可构建（现有单测保持通过）；`skein`/`dev` Feature 的集成代码用 `#[cfg(feature = ...)]` 隔离，默认 Feature 不安装 `SkeinPlugin`、BRP 或编辑器面板。
- 公开自由函数与类型命名不再引入额外别名；后文表格中列出的名称均为最终名称。

## 3. 冻结的预设与材质接口

### 3.1 `AnimePreset` 与 `AnimePresetKey`（`src/preset.rs`）

```rust
pub enum AnimePreset {
    #[default]
    GenshinClassic,
    ZzzHybridPbr,
}
```

- 默认值：`AnimePreset::GenshinClassic`（已由现有单测锁定）。
- 字符串标识（manifest / extras / 日志唯一规范名，区分大小写）：`"GenshinClassic"`、`"ZzzHybridPbr"`。
- 已有方法保持签名：`AnimePreset::flag(self) -> u32`、`AnimePreset::key(self) -> AnimePresetKey`、`AnimePresetKey::from_preset(AnimePreset)`、`AnimePresetKey::bits(self) -> u32`。
- 新增方法：`AnimePreset::as_str(self) -> &'static str`、`AnimePreset::parse(s: &str) -> Option<Self>`（仅接受上述两个规范字符串）。
- `AnimePresetKey` 位定义冻结：`GENSHIN_CLASSIC = 1 << 0`（`0b0001`）、`ZZZ_HYBRID_PBR = 1 << 1`（`0b0010`）。任何有效 `AnimePresetKey`/`AnimeMaterialKey` 恰有一个预设位为 1。

### 3.2 `AnimeMaterialKey` 与 `#[bind_group_data]`（`src/material/key.rs`）

```rust
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct AnimeMaterialKey(u32);
```

- 标注在材质上的绑定组键：`#[bind_group_data(AnimeMaterialKey)]`，并实现 `From<&AnimeCharacterMaterial> for AnimeMaterialKey`。
- 位定义（与 WESL shader-def 名称一一对应，并导出同名常量）：

| 位 | 常量 | 值 | 对应 WESL shader-def | 语义 |
| --- | --- | --- | --- | --- |
| 0 | `GENSHIN_CLASSIC` | `1 << 0` | `PRESET_GENSHIN` | 选中 `GenshinClassic`（与 `AnimePresetKey::GENSHIN_CLASSIC` 同位） |
| 1 | `ZZZ_HYBRID_PBR` | `1 << 1` | `PRESET_ZZZ` | 选中 `ZzzHybridPbr`（与 `AnimePresetKey::ZZZ_HYBRID_PBR` 同位） |
| 2 | `HAS_NORMAL_MAP` | `1 << 2` | `HAS_NORMAL_MAP` | `normal` 槽绑定有效纹理 |
| 3 | `HAS_MATCAP_ARRAY` | `1 << 3` | `HAS_MATCAP_ARRAY` | `matcap_array` 槽绑定有效 `Texture2DArray` |
| 4 | `PREPASS_PIPELINE` | `1 << 4` | `PREPASS_PIPELINE` | prepass 管线特化（与 main 共用同一材质定义，仅此位不同） |
| 5 | `FACE_SDF_ENABLED` | `1 << 5` | `FACE_SDF_ENABLED` | 面部材质启用 `FaceSDF` 分支 |
| 6 | `DEPTH_EDGE_LIGHT_ENABLED` | `1 << 6` | `DEPTH_EDGE_LIGHT_ENABLED` | 主着色启用屏幕空间深度边缘光 |
| 7 | `HAIR_SHADOW_ENABLED` | `1 << 7` | `HAIR_SHADOW_ENABLED` | 主着色启用屏幕空间刘海阴影采样 |
| 8 | `DOUBLE_SIDED` | `1 << 8` | —（仅管线特化） | 双面渲染：`cull_mode = None`；单面保持 `Some(Face::Back)`。不进入 WESL shader-def 表 |
| 9..31 | 保留 | — | — | 不得占用；预留后续集成 Issue 通过新 ADR 分配 |

- `AnimeMaterialKey::from_preset(preset)` 只设置对应预设位；`From<&AnimeCharacterMaterial>` 由 `preset`、各槽是否有效、`config.material_kind` 与全局启用的渲染特性合成；`key.with_prepass()` 设置 `PREPASS_PIPELINE`。
- 不变量：预设位 0、1 **互斥且必须恰有一个**；`PREPASS_PIPELINE` 不改变预设位；`bits()` 返回原始 `u32`；同一材质配置必须产生相等的 key（MAT-01 单测覆盖相等性与 swizzle/config 序列化）。
- 管线特化（`Material::specialize`）把 key 中置位的特性映射为同名 WESL shader-def；不得出现未列出的自定义 shader-def 名称。Bevy 内置蒙皮/Morph shader-def 由 `MeshPipeline` 提供，不进入 `AnimeMaterialKey`。`DOUBLE_SIDED` 是第 8 位的纯管线特化位：`AnimeCharacterMaterial::double_sided == true` 时设置该位并把 `cull_mode` 设为 `None`，片元/预备阶段用 `@builtin(front_facing)` 翻转背面世界法线。

### 3.3 `AnimeCharacterMaterial` 与 6 槽绑定布局（`src/material/anime_material.rs`）

`AnimeCharacterMaterial` 是独立 `Material`，**不继承** `StandardMaterial` / `ExtendedMaterial`。字段冻结如下（字段名即槽名）：

```rust
#[derive(Asset, TypePath, AsBindGroup, Clone, Debug)]
#[bind_group_data(AnimeMaterialKey)]
pub struct AnimeCharacterMaterial {
    #[uniform(0, AnimeMaterialUniform)]
    pub uniform: AnimeMaterialUniform,
    #[texture(1)]
    #[sampler(2)]
    pub base_color: Handle<Image>,
    #[texture(3)]
    #[sampler(4)]
    pub normal: Option<Handle<Image>>,
    #[texture(5)]
    #[sampler(6)]
    pub packed_map_a: Option<Handle<Image>>,
    #[texture(7)]
    #[sampler(8)]
    pub packed_map_b: Option<Handle<Image>>,
    #[texture(9)]
    #[sampler(10)]
    pub ramp_lut: Handle<Image>,
    #[texture(11, dimension = "2d_array")]
    #[sampler(12)]
    pub matcap_array: Option<Handle<Image>>,
    pub preset: AnimePreset,
    pub config: AnimeMaterialConfig,
}
```

`AnimeMaterialUniform` 通过 `#[uniform(0, AnimeMaterialUniform)]` 绑定到 binding 0，由 `config` 与运行态参数打包（字段见下表）；`preset`/`config` 是非绑定 Rust 字段，不直接进入 bind group。`matcap_array` 必须声明 `dimension = "2d_array"`（`#[texture(11, dimension = "2d_array")]`，否则 Bevy 默认按 `texture_2d` 处理）；`sample_type` 如需显式指定以 Bevy 0.20 `AsBindGroup` 支持语法为准（通常为 `sample_type = "float"`）。绑定组布局唯一冻结为：

| 槽 | 类型 | 纹理 binding | 采样器 binding | 必需性（由诊断强制，见资产规范） |
| --- | --- | --- | --- | --- |
| `base_color` | `Texture2D<f32>` | 1 | 2 | 必需；sRGB |
| `normal` | `Texture2D<f32>` | 3 | 4 | `GenshinClassic` 可选；`ZzzHybridPbr` 标配 |
| `packed_map_a` | `Texture2D<f32>` | 5 | 6 | Genshin=`LightMap`（ILM）；ZZZ=`Mix1` |
| `packed_map_b` | `Texture2D<f32>` | 7 | 8 | 按 `config.packed_map_b_role` 绑定 `FaceSDF`/`MetalMap`/`HairSpec`/`Mix0` 或留空 |
| `ramp_lut` | `Texture2D<f32>` | 9 | 10 | 必需；Genshin=10 行昼夜 Ramp；ZZZ=5×5 曲线图集 |
| `matcap_array` | `Texture2DArray<f32>` | 11 | 12 | 可选；ZZZ MatCap 层；Genshin 恒为 `HAS_MATCAP_ARRAY = false` |
| uniform | `AnimeMaterialUniform` | 0 | — | 由 `config` 打包；每阶段纹理槽位计数恒为 ≤ 6 |

- **纹理预算硬约束**：`AsBindGroup` 声明的纹理槽位固定为 6、采样器槽位固定为 6（共 12 个纹理/采样器 binding）；不得新增第 7 张材质纹理。`matcap_array` 以单个 `Texture2DArray` 承载多层 MatCap，只消耗 1 个纹理槽。
- 主入口与 `prepass_fragment_shader` 共用 `AnimeCharacterMaterial`；prepass 特化只设置 `PREPASS_PIPELINE` 位，不新增材质类型。
- `AnimeFaceUniform`（定义于 `src/face/rig.rs`，承载头部世界前向/右向向量与水平旋转参数）由 `AnimeRigSyncPlugin` 提取到渲染世界；它不得占用上表 6 个纹理槽或 12 个 texture/sampler binding，由 MAT-06 以独立 uniform 绑定接入（具体 binding 号在 MAT-01/MAT-06 实现时固定并测试，但不得改变 1..=12 的槽位编号）。
- Bindless 由 PERF-01 按 Bevy 0.20 方式在 `#[bind_group_data]` 与 `AsBindGroup` 上接入；非 bindless 路径必须保留且行为一致。FND-06/MAT-01 阶段先跑通非 bindless 路径。

`AnimeMaterialUniform` 字段（`src/material/anime_material.rs`，由 `AnimeMaterialConfig` 与运行态参数打包，供 WESL 读取）：

| 字段 | 类型 | 来源 |
| --- | --- | --- |
| `material_kind` | `u32` | `config.material_kind` 编码（0=Body, 1=Face, 2=Hair, 3=Metal） |
| `flags` | `u32` | 材质相关标志位（与 `AnimeMaterialKey` 对应的低 8 位） |
| `specular_color` | `[f32; 4]` | `config.specular_color` RGB + `specular_intensity` |
| `matcap_tint` | `[f32; 4]` | `config.matcap_tint` RGB + 有效 MatCap 层数 |
| `swizzle_packed_map_a` | `[u32; 4]` | `ChannelSwizzle` 4 通道编码 |
| `swizzle_packed_map_b` | `[u32; 4]` | `ChannelSwizzle` 4 通道编码 |
| `packed_map_b_role` | `u32` | `PackedMapBRole` 编码（0=Auto, 1=FaceSdf, 2=MetalMap, 3=HairSpec, 4=Mix0, 5=Unused） |
| `ramp_shadow_range` | `f32` | `config.ramp_shadow_range` |
| `reserved` | `[f32; 3]` | 保留，写 0 |

`AnimeFaceUniform` 冻结字段：`face_forward: [f32; 4]`（xyz 世界前向，w=0）、`face_right: [f32; 4]`（xyz 世界右向，w=0）、`light_xz_rotation: f32`（弧度，默认 0）、`reserved: [f32; 3]`。

### 3.4 `ChannelSwizzle` 与材质配置（`src/config.rs`）

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Reflect, Serialize, Deserialize)]
pub enum SwizzleChannel { R, G, B, A, One, Zero }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Reflect, Serialize, Deserialize)]
pub struct ChannelSwizzle {
    pub r: SwizzleChannel,
    pub g: SwizzleChannel,
    pub b: SwizzleChannel,
    pub a: SwizzleChannel,
}

impl ChannelSwizzle {
    pub const IDENTITY: Self; // r=R, g=G, b=B, a=A
    pub const fn new(r: SwizzleChannel, g: SwizzleChannel, b: SwizzleChannel, a: SwizzleChannel) -> Self;
    pub fn apply(&self, texel: [f32; 4]) -> [f32; 4]; // CPU 参考：One=1.0, Zero=0.0
}
```

- 序列化形态：`SwizzleChannel` 的字符串为 `"R"`、`"G"`、`"B"`、`"A"`、`"One"`、`"Zero"`；`ChannelSwizzle` 为 `{"r": "R", "g": "G", "b": "B", "a": "A"}`。
- 仅作用于采样后的 `packed_map_a` / `packed_map_b`；`base_color`、`normal`、`ramp_lut`、`matcap_array` 不使用 `ChannelSwizzle`。语义解包在 swizzle 之后进行（详见 [`asset_spec.md`](asset_spec.md) 第 3 节）。

`AnimeMaterialConfig`（`Reflect, Clone, Debug, PartialEq, Serialize, Deserialize`）字段与默认值冻结如下：

| 字段 | 类型 | 默认值 | 语义 |
| --- | --- | --- | --- |
| `swizzle_packed_map_a` | `ChannelSwizzle` | `ChannelSwizzle::IDENTITY` | `packed_map_a` 通道重映射 |
| `swizzle_packed_map_b` | `ChannelSwizzle` | `ChannelSwizzle::IDENTITY` | `packed_map_b` 通道重映射 |
| `packed_map_b_role` | `PackedMapBRole` | `PackedMapBRole::Auto` | `packed_map_b` 语义角色；`Auto` 按预设与 `material_kind` 解析 |
| `material_kind` | `AnimeMaterialKind` | `AnimeMaterialKind::Body` | 部位类型，决定槽位解析与着色分支 |
| `specular_color` | `[f32; 3]` | `[1.0, 1.0, 1.0]` | 线性 RGB 高光色（Genshin `LightSpecColor` / ZZZ `UserSpecularColor`） |
| `specular_intensity` | `f32` | `1.0` | 高光强度乘子 |
| `matcap_tint` | `[f32; 3]` | `[1.0, 1.0, 1.0]` | 线性 RGB MatCap 染色 |
| `matcap_layers` | `u32` | `4` | `matcap_array` 有效层数（1..=8，超界诊断） |
| `ramp_shadow_range` | `f32` | `0.5` | Genshin Ramp 阴影范围（用于 `1.0 / ramp_shadow_range - 0.003`） |

配套枚举冻结：

```rust
pub enum PackedMapBRole { Auto, FaceSdf, MetalMap, HairSpec, Mix0, Unused }
pub enum AnimeMaterialKind { Body, Face, Hair, Metal }
pub enum AnimeOutlineWeightChannel { Auto, VertexColorAlpha, VertexColorRed }
pub enum AnimeTextureSlot { BaseColor, Normal, PackedMapA, PackedMapB, RampLut, MatcapArray }
```

上述枚举（`PackedMapBRole`、`AnimeMaterialKind`、`AnimeOutlineWeightChannel`、`AnimeTextureSlot`）均实现 `Clone, Copy, Debug, PartialEq, Eq, Hash, Reflect, Serialize, Deserialize`；序列化字符串使用各自变体名（如 `"FaceSdf"`、`"Mix0"`、`"Body"`），非法值触发 `InvalidConfig`。

`PackedMapBRole::Auto` 解析规则：

| 预设 | `material_kind` | `Auto` 解析结果 |
| --- | --- | --- |
| `GenshinClassic` | `Face` | `FaceSdf` |
| `GenshinClassic` | `Hair` | `HairSpec` |
| `GenshinClassic` | `Metal` | `MetalMap` |
| `GenshinClassic` | `Body` | `Unused`（即使绑定纹理也按未启用处理） |
| `ZzzHybridPbr` | `Face` | `FaceSdf` |
| `ZzzHybridPbr` | `Body` / `Hair` / `Metal` | `Mix0` |

显式指定与预设不兼容的角色（例如 `GenshinClassic` + `Mix0`）触发诊断 `UnsupportedSlotRole`。

## 4. 冻结 ECS 组件与资源（`src/components.rs` / `src/config.rs`）

所有组件均实现 `Component + Reflect + #[reflect(Component)] + Default + Clone + Debug`（下表中另有说明者除外）。

| 类型 | 类别 | 字段（含默认值） | 语义 |
| --- | --- | --- | --- |
| `AnimeOutline` | 组件（标记） | 无 | 标记参与 `AnimeOutlinePhase` 的网格 |
| `AnimeOutlineSettings` | 组件 | `enabled: bool = true`；`width: f32 = 1.0`；`depth_min: f32 = 0.25`；`depth_max: f32 = 40.0`；`vertex_color_weight: AnimeOutlineWeightChannel = Auto`；`z_bias: f32 = 0.0005` | 每网格描边配置；`width` 为基准屏幕像素宽度，`depth_min`/`depth_max` 为视空间深度钳位，`z_bias` 为裁剪空间 Z 偏置；`Auto` 解析为 Genshin=`VertexColorAlpha`、ZZZ=`VertexColorRed` |
| `AnimeEyebrowOverlay` | 组件（标记） | 无 | 标记眉眼/睫毛网格，仅由 `EyebrowOverlayPass` 叠加 |
| `AnimeHairPart` | 组件（标记） | 无 | 标记刘海/前发网格，供 `HairMaskPass` 与模板 Pass 写入模板值 |
| `AnimeHairShadowProxy` | 组件（标记） | 无 | 标记可选刘海阴影代理网格，供代理阴影 Pass 正片叠底 |
| `AnimeHeadBoneTag` | 组件（标记） | 无 | 挂在头部骨骼实体上；`AnimeRigSyncPlugin` 据此解析 `HeadDirectionTracker` |
| `HeadDirectionTracker` | 组件 | `head_bone: Entity`（`Default` 使用占位 `Entity::PLACEHOLDER`） | 挂在角色根/骨架实体，指向头部骨骼；`PostUpdate` 读取其 `GlobalTransform` |
| `AnimeMaterialPreset` | 组件 | `preset: AnimePreset = GenshinClassic`；`config: AnimeMaterialConfig = Default` | 显式指定/覆盖 glTF 转换出的材质预设配置，供 manifest/extras/skein 使用 |
| `AnimeCameraPreset` | 组件（挂 `Camera3d`） | `enable_depth_edge_light: bool = true`；`enable_hair_shadow: bool = true`；`enable_eyebrow_overlay: bool = true`；`enable_outline: bool = true`；`enable_contact_shadows: bool = true`；`enable_character_posm: bool = true`；`enable_logc_lut: bool = true`；`logc_lut: Option<Handle<Image>> = None` | 一键装配默认相机约定；各 bool 与质量档位取交集；`logc_lut` 为 `Some` 且启用时运行 LogC LUT Pass |
| `AnimeQualityPreset` | 枚举，同时实现 `Component + Resource` | `PcHigh`（默认） / `MobileMedium` / `WebLow` | 质量档位；插件默认插入 Resource `PcHigh`；相机实体上的同名组件覆盖全局 Resource |
| `AnimeDayNight` | Resource | `weight: f32 = 0.0` | 昼夜 Ramp 权重，`0.0`=白天（Ramp 0..4 行），`1.0`=夜晚（Ramp 5..9 行），采样前钳位到 `[0, 1]` |

`AnimeOutlineSettings` 保持现有公开字段名 `enabled`、`width`，其余字段为 FND-02 冻结新增；后续实现以本表为准。

`AnimeQualityPreset` 字符串规范名：`"PcHigh"`、`"MobileMedium"`、`"WebLow"`（文档别名为 PC High / Mobile Medium / Web Low）。

## 5. `Core3d` 渲染阶段顺序与职责

Bevy 0.20 使用 Render-Graph-as-Systems 与 `chain_weak` 弱排序，因此所有跨阶段依赖必须显式 `.after(...)` / `.before(...)`。冻结的自定义排序集合定义于 `src/outline/mod.rs`（对全插件可见并导出）：

```rust
#[derive(SystemSet, Clone, PartialEq, Eq, Hash, Debug)]
pub enum AnimeRenderSet {
    PrepassHairMask,
    Outline,
    EyebrowOverlay,
    ShadowFeatures,
    PostLogcLut,
}
```

阶段总顺序（唯一规范，源自任务冻结顺序）：

| 顺序 | 阶段 / Pass | 所在 `Core3dSystems` 调度集合 | 排序约束 | 职责与硬约束 |
| --- | --- | --- | --- | --- |
| 1 | `DepthPrepass`（Bevy 内置） | `Prepass` | Bevy 内置顺序 | 生成主视图深度；供深度边缘光、发影与描边深度共享 |
| 2 | `NormalPrepass`（Bevy 内置） | `Prepass` | 紧随 `DepthPrepass` | 生成视空间法线；供边缘光/`prepass_fragment_shader` |
| 3 | `HairMaskPass`（`AnimeRenderSet::PrepassHairMask`） | `Prepass` | `.after(Prepass)`，`.before(MainPass)` | 仅绘制 `AnimeHairPart` 网格到全分辨率 `R8Unorm` 单通道视图纹理（线性、Clamp、无 Mipmap）；若质量档禁用则纹理不创建、着色器 `HAIR_SHADOW_ENABLED = false` |
| 4 | `MainPass`（Bevy 内置 + 自定义材质主着色） | `MainPass` | `.after(PrepassHairMask)` | 绘制 `AnimeCharacterMaterial` 主着色：`@if(PRESET_GENSHIN)`/`@if(PRESET_ZZZ)` 特化；开启 `DEPTH_EDGE_LIGHT_ENABLED` 时读取 prepass 深度与视空间法线做屏幕空间深度偏移边缘光；开启 `HAIR_SHADOW_ENABLED` 时采样 `HairMaskPass` 纹理与 `DepthPrepass` 比较压入刘海阴影 Ramp；普通 `StandardMaterial` 不受影响 |
| 5 | `AnimeOutlinePhase`（`AnimeRenderSet::Outline`） | `MainPass`（`.after` 内置 MainPass 系统） | 在 `MainPass` 之后、`EyebrowOverlay` 之前 | 自研 `SortedRenderPhasePlugin`；复用 `MeshPipeline` 的 `MeshLayouts`、蒙皮/Morph 布局（`SkinUniforms`、Morph Storage Buffer、`setup_morph_and_skinning_defs` 与内置 skinning WESL 模块）；共享主 Pass 深度缓冲，不创建独立深度；`Face::Front`（剔除正面、绘制外扩背面壳）；片元端直接复用主材质绑定组读取 `base_color`/`packed_map_a` 等；Genshin 按 `LightMap.a` 5 分区查表固定描边色，ZZZ 使用动态 HSV 压暗公式；顶点权重通道由 `AnimeOutlineSettings.vertex_color_weight` 决定 |
| 6 | `EyebrowOverlayPass`（`AnimeRenderSet::EyebrowOverlay`） | `MainPass` | `.after(AnimeRenderSet::Outline)`、`.before(AnimeRenderSet::ShadowFeatures)`、`.before(PostProcess)` | 独立 Depth-Stencil 目标，随相机分辨率缩放；格式探测/回退唯一顺序：`Depth32FloatStencil8` → `Depth24PlusStencil8` → 不支持时整体禁用并告警（`StencilSupport::Disabled`）；子阶段：① 清深度=1.0、模板=0，将不透明角色头部/遮挡物写入深度且不写颜色，其中 `AnimeHairPart` 网格（通过深度测试者）写入模板值 `1`；② 绘制 `AnimeEyebrowOverlay` 网格，`StencilCompare = Equal(1)`、`StencilReference = 1`、深度比较 `Always`（忽略刘海深度）、剔除背面（强制仅正面可见）、Alpha 混合叠加到主 `ViewTarget`；必须规避自动合批干扰（对相关实体禁用自动合批或按模板引用分桶）。能力探测由 `StencilSupport` 提供纯 CPU 可测的 `select_from(has_d32fs8: bool, has_d24s8: bool) -> StencilSupport` 与 `texture_format(self) -> Option<TextureFormat>` |
| 7 | `ContactShadows` / 可选 POSM（`AnimeRenderSet::ShadowFeatures`） | `MainPass`（`.after(AnimeRenderSet::EyebrowOverlay)`、`.before(PostProcess)`） | `.after(EyebrowOverlay)`、`.before(PostLogcLut)` | `ContactShadows` 通过 Bevy 原生相机 `ContactShadows` 组件与光源 `contact_shadows_enabled` 接入，并由 `AnimeCameraPreset` 按质量档启停；面部材质执行自阴影屏蔽（避免角色自身投影压脏 SDF/刘海影，同时保留场景遮挡阴影并设防双重压暗阈值）；可选 `CharacterCloseupShadowPlugin`（POSM）以纯深度正交相机贴合角色包围盒/头部渲染 1024×1024 局部阴影图并与 CSM 距离渐隐衔接；禁用时完全退回原生 CSM/ContactShadows，角色 despawn 后无相机/贴图泄漏 |
| 8 | `LogcLutPass`（`AnimeRenderSet::PostLogcLut`） | `PostProcess` | `.before(Tonemapping)`，仅在相机 `Tonemapping::Linear` 且 `enable_logc_lut && logc_lut.is_some()` 时启用 | 基于 `FullscreenMaterialPlugin` / `FullscreenMaterial`（`AnimeLogcLutMaterial`）：HDR 线性 → LogC（`clamp(0.386036 + 0.0734998 * log2(5.5555558 * x + 0.047996), 0, 1)`）→ 3D LUT（或打包 2D strip）采样与高光压缩 → 输出；不得改变 `MainPass` 之前的数据；无 LUT 句柄时 Pass 不调度、无副作用 |
| 9 | `Tonemapping::Linear`（Bevy 内置） | `PostProcess` | `.after(AnimeRenderSet::PostLogcLut)` | 默认相机必须使用 `Tonemapping::Linear`；禁用 ACES 默认去饱和。若相机为其他 `Tonemapping` 变体，发出 `ANIME_TONEMAPPING_NONLINEAR` 告警并跳过 LogC LUT（避免双重/错误映射） |

补充约束：

- **独立 Depth-Stencil 降级**：`StencilSupport`（`src/face/stencil.rs`）冻结为：

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StencilSupport {
    Depth32FloatStencil8,
    Depth24PlusStencil8,
    Disabled,
}

impl StencilSupport {
    pub fn select_from(has_d32fs8: bool, has_d24s8: bool) -> Self;
    pub fn texture_format(self) -> Option<wgpu_types::TextureFormat>;
}
```

  `select_from(true, _)` = `Depth32FloatStencil8`；否则 `select_from(false, true)` = `Depth24PlusStencil8`；否则 `Disabled`。`Disabled` 时 `EyebrowOverlayPass` 完全跳过并发出稳定诊断 `ANIME_STENCIL_UNSUPPORTED`（每相机一次），不得 panic、不得回退到无模板近似方案。
- **深度边缘光与发影的 MSAA 冲突**：默认相机强制 `Msaa::Off`；若检测到 `Msaa` 非 `Off` 且启用 `enable_depth_edge_light` 或 `enable_hair_shadow`，发出 `ANIME_MSAA_CONFLICT` 诊断并自动关闭这两项依赖 Prepass 采样的特性（其余 Pass 继续），避免在 WebGPU 等后端触发 wgpu 验证错误。
- **深度边缘光**必须在主材质片元内完成（非独立全屏 Pass）：视空间法线投影到屏幕方向，按视空间深度缩放固定像素偏移，比较偏移处线性深度与当前深度差；只对角色材质生效。
- **普通场景物体**不进入 `AnimeOutlinePhase`、`EyebrowOverlayPass`、`HairMaskPass` 与 POSM 角色队列；它们继续走 Bevy 原生 `StandardMaterial` + 标准 `MainPass`。
- **排序实现细节**：自定义系统注册时必须显式锚定到 `Core3dSystems::Prepass` / `MainPass` / `PostProcess` 及上述 `AnimeRenderSet`，不得依赖弱排序隐式先后。

## 6. 默认相机约定、质量分级与 Feature 矩阵

### 6.1 默认相机约定

`AnimeCameraPreset` 挂到 `Camera3d` 后，`src/outline/edge_light.rs` 的相机配置系统（或 `AnimeCameraPreset` 的 `on_add` 钩子）必须确保以下基线：

| 相机配置项 | 冻结默认值 | 说明 |
| --- | --- | --- |
| `Msaa` | `Msaa::Off` | 必须在任何 Prepass/屏幕空间 Pass 之前生效；非 `Off` 时按 5 节诊断并降级 |
| `DepthPrepass` | 挂载（High/Medium；Low 不挂载） | 深度边缘光/发影/描边共享深度依赖 |
| `NormalPrepass` | 挂载（High/Medium；Low 不挂载） | 视空间法线供边缘光与 Prepass 着色 |
| `Tonemapping` | `Tonemapping::Linear` | 不使用 `Tonemapping::None` / ACES；保证分级后抖动与钳位 |
| `ContactShadows` | 挂载（High/Medium；Low 不挂载） | 与 `enable_contact_shadows`、质量档取交集 |
| `logc_lut` | `None`（由应用提供句柄后启用） | `Some` 且 `enable_logc_lut` 时启用 `LogcLutPass` |
| 深度格式 | 主 3D 管线沿用 Bevy `CORE_3D_DEPTH_FORMAT`（`Depth32Float`）；眉眼 Pass 使用第 5 节独立 Depth-Stencil | 不 Fork 引擎、不改全局深度格式 |

示例与测试必须显式包含 `AnimeCameraPreset`（或手动声明等价配置）；离屏测试夹具（FND-03）与集成示例（MAT-08/OUT-05/FACE-05）均以此为准。

### 6.2 三档质量分级表（`AnimeQualityPreset`）

| 特性 / 开关 | `PcHigh`（PC High） | `MobileMedium`（Mobile Medium） | `WebLow`（Web Low） |
| --- | --- | --- | --- |
| `Msaa` | `Off` | `Off` | `Off` |
| `Tonemapping` | `Linear` | `Linear` | `Linear` |
| `DepthPrepass` | 开 | 开 | 关 |
| `NormalPrepass` | 开 | 开 | 关 |
| 屏幕空间深度边缘光 | 开 | 开 | 关 |
| `HairMaskPass`（`R8Unorm`） | 开 | 关 | 关 |
| 屏幕空间刘海阴影 | 开 | 关 | 关 |
| `AnimeHairShadowProxy` 代理发影 | 开（有代理网格时） | 开（有代理网格时） | 关 |
| `EyebrowOverlayPass`（独立 Depth-Stencil） | 开 | 关（不做眉眼透发） | 关（不做眉眼透发） |
| `ContactShadows` | 开 | 开 | 关 |
| POSM（`CharacterCloseupShadowPlugin`） | 开（可选插件） | 关 | 关 |
| LogC LUT 后处理 | 开（有 LUT 句柄时） | 开（有 LUT 句柄时） | 关 |
| `AnimeOutlinePhase` | 开（完整 FOV/深度等宽） | 开（完整） | 开（基础描边，固定顶点权重） |
| `matcap_array`（`HAS_MATCAP_ARRAY`） | 开 | 开 | 关（着色回退中性 MatCap `[1,1,1]`） |
| Bindless（PERF-01 后） | 开 | 开 | 关（CPU/非 bindless 路径） |
| 主材质双预设 | 开 | 开 | 开 |

- 质量档位选择生效优先级：相机实体上的 `AnimeQualityPreset` 组件 > 全局 Resource `AnimeQualityPreset`（插件默认插入 `PcHigh`）。相机 `AnimeCameraPreset` 的 bool 字段只能在此基础上进一步关闭，不能越过质量档开启（取交集）。
- PERF-02 负责实现档位与降级开关，并在 `wasm32-unknown-unknown` 编译检查时记录状态（本机无 Web/Mobile/Metal 实机环境时须标注“需另行验证”）。

### 6.3 Feature 开关矩阵

| Feature 组合 | 启用的额外依赖 | 编译内容与行为 | 硬约束 |
| --- | --- | --- | --- |
| `default`（`= []`） | 无 | 核心库、所有公开组件/材质/插件、Reflect 注册、嵌入式 WESL；不安装 `SkeinPlugin`，不引入 BRP/编辑器 | 普通依赖树不含 `bevy_winit`/`bevy_audio`/`bevy_ui`；默认 Feature 零 BRP 副作用 |
| `skein` | `bevy_skein = "0.7.0"`（optional） | 在 `AnimeCharacterPlugin`/`AnimeAssetPlugin` 装配 `SkeinPlugin` 与 glTF extension handler；使 glTF `extras.skein` 组件在场景生成时实例化 | 仅 `#[cfg(feature = "skein")]` 引用 `bevy_skein`；默认不编译；注册会 panic 的 Reflect 类型必须完整注册（`#[reflect(Component)]`） |
| `dev` | `bevy-inspector-egui = "0.38.0"`（optional） | 编译 `src/dev/mod.rs` 与 `src/dev/lookdev.rs`：Look-Dev 面板、虚拟太阳、昼夜 Ramp、单通道隔离、WESL 热重载；提供 dev 示例 | 仅 `#[cfg(feature = "dev")]` 引用；不得污染默认示例/库依赖树 |
| `skein` + `dev` | 两者 | `--all-features` CPU 门禁覆盖；两个集成必须可共存且类型只注册一次 | 不得因重复注册 panic 或产生 clippy warning |

- 依赖变更只能由对应里程碑集成 Issue 合入根 `Cargo.toml` / `Cargo.lock`；FND-02 仅冻结上述 Feature 与版本锁定现状。
- 验证矩阵：`.\scripts\check.ps1 -Fast` 覆盖默认 Feature；`.\scripts\check.ps1` 的 `--all-features` clippy/test 覆盖 `skein` / `dev` 共存；`skein` feature 的 glTF extras 实例化测试由 MAT-02/TOOL-03 落地。

## 7. WESL 着色器路径与编译验证

### 7.1 嵌入式 WESL 文件清单与路径约定

所有着色器均为 `.wesl`（不使用 GLSL 或旧预处理），统一位于 `src/shaders/`，并在 `src/lib.rs` / `AnimeCharacterPlugin::build` 通过 Bevy 0.20 `embedded_asset!` 注册：

| 文件路径 | 逻辑嵌入式路径 | 入口 / 职责 | 主要 shader-def |
| --- | --- | --- | --- |
| `src/shaders/anime_material.wesl` | `embedded://bevy_hoyo_npr/shaders/anime_material.wesl` | 主材质顶点/片元与 `prepass_fragment_shader`（共用同一文件，用 `@if(PREPASS_PIPELINE)` 区分） | `PRESET_GENSHIN`, `PRESET_ZZZ`, `PREPASS_PIPELINE`, `HAS_NORMAL_MAP`, `HAS_MATCAP_ARRAY`, `FACE_SDF_ENABLED`, `DEPTH_EDGE_LIGHT_ENABLED`, `HAIR_SHADOW_ENABLED` |
| `src/shaders/anime_outline.wesl` | `embedded://bevy_hoyo_npr/shaders/anime_outline.wesl` | 描边壳顶点外扩与片元着色（Genshin 5 分区查表 / ZZZ 动态 HSV），复用 `MeshPipeline` 蒙皮/Morph 布局与 skinning 模块 | `PRESET_GENSHIN`, `PRESET_ZZZ` + `MeshPipeline` 内置蒙皮/Morph defs |
| `src/shaders/eyebrow_overlay.wesl` | `embedded://bevy_hoyo_npr/shaders/eyebrow_overlay.wesl` | 眉眼模板叠加顶点/片元 | 无预设分流（模板与深度状态由管线配置） |
| `src/shaders/hair_mask.wesl` | `embedded://bevy_hoyo_npr/shaders/hair_mask.wesl` | 前发 Mask 顶点/片元（输出 `R8Unorm` 覆盖率） | 无预设分流 |
| `src/shaders/hair_shadow_proxy.wesl` | `embedded://bevy_hoyo_npr/shaders/hair_shadow_proxy.wesl` | 可选代理网格阴影片元（正片叠底） | 无预设分流 |
| `src/shaders/logc_lut.wesl` | `embedded://bevy_hoyo_npr/shaders/logc_lut.wesl` | `LogcLutPass` 全屏材质顶点/片元（LogC 映射 + LUT 采样 + 高光压缩） | `LOG_LUT_3D`（可选：3D LUT 纹理 vs 2D strip 采样） |
| `src/shaders/common/math.wesl` | 模块导入 | 公共数学与通道：Swizzle/通道解包、Half-Lambert、GGX、HSV、LogC、Fresnel 辅助 | 无 |
| `src/shaders/common/lighting.wesl` | 模块导入 | 光照与高光：Blinn-Phong 硬边、风格化 GGX、解析式头发高光、边缘光/发影辅助 | `PRESET_*` 由导入方传播 |
| `src/shaders/common/ramp.wesl` | 模块导入 | Ramp 采样：10 行昼夜 Ramp、5×5 曲线图集、行中心与安全钳位 | 无 |
| `src/shaders/common/sdf.wesl` | 模块导入 | 面部 SDF：水平投影光照、XZ 旋转矩阵、左右 U 翻转、软边界比较 | 无 |

路径与导入约定：

- WESL 模块根固定为 `src/shaders/`；根着色器通过 WESL 模块路径导入 `common/{math,lighting,ramp,sdf}.wesl`（`common::math` 等）；Bevy 内置模块按 Bevy 0.20 WESL 路径导入（如 `bevy_pbr::...`、skinning 模块）。不得复制 Bevy 内置 skinning/morph WESL 代码。
- 逻辑路径以 `embedded://bevy_hoyo_npr/shaders/<file>` 为准；Rust 侧加载统一使用 `embedded://` 路径或 `load_embedded_asset!`，不得硬编码文件系统绝对路径。
- 根着色器统一使用 WESL `@if(...)` 与 shader-def 常量做静态特化，不写运行时预设分支；预设两个 def 互斥（`PRESET_GENSHIN` 与 `PRESET_ZZZ` 恰一个为真）。
- 每个根 `.wesl` 文件归属其消费模块（`anime_material.wesl` → `src/material/`；`anime_outline.wesl` → `src/outline/`；`eyebrow_overlay.wesl`/`hair_mask.wesl`/`hair_shadow_proxy.wesl` → `src/face/`；`logc_lut.wesl` → `src/post/`），但所有文件统一由 `AnimeCharacterPlugin` 通过 `embedded_asset!` 注册，避免插件按需添加时漏注册。

### 7.2 WESL 编译验证方式（`tests/wesl_compile.rs`，FND-06）

- 使用 dev-dependencies 锁定的 `wesl 0.6.0`（启用 `naga-ext`）加载并编译 `.wesl` 源，产出 WGSL；再用 `naga 30.0.2`（启用 `wgsl-in`）的解析器与 `Validator`（`ValidationFlags::all()`、`Capabilities::all()`）校验，任何编译/验证错误使测试失败。
- **无 GPU、无窗口**：测试只做 CPU 编译验证，属于默认 `.\scripts\check.ps1` 门禁，不得标记 `#[ignore]`。
- 环境定位/回退：WESL 编译测试需要定位本地 Cargo registry 中的 Bevy 内置 WESL 源码（如 `bevy_pbr`）。测试夹具必须按 `CARGO_HOME` → `%USERPROFILE%\.cargo` → `$HOME/.cargo` 顺序定位 Cargo home，再在 `<cargo-home>/registry/src/<hash>/bevy_pbr-<version>` 中按 `Cargo.lock` 精确版本匹配（Bevy `0.20.1`）读取源码并传给 `wesl` 编译器；若 `CARGO_HOME`/`USERPROFILE`/`HOME` 未设置或指向无效目录，不得用空临时目录替代，应显式报错并给出缺失的 registry 路径提示。解析结果每测试进程只计算一次，避免竞态。
- Shader-def 矩阵必须覆盖（每个组合均编译 + naga 校验）：
  - `anime_material.wesl`：`{PRESET_GENSHIN, PRESET_ZZZ}` × `{PREPASS_PIPELINE 开/关}` × `HAS_NORMAL_MAP` / `HAS_MATCAP_ARRAY` / `FACE_SDF_ENABLED` / `DEPTH_EDGE_LIGHT_ENABLED` / `HAIR_SHADOW_ENABLED` 五个布尔位的完整枚举（2 × 2 × 2^5 = 128 组，main 与 prepass 入口都验证）；同时验证非法组合（两预设位同时为真或都不为真）被 Rust 侧 key 构造器拒绝（不进入编译矩阵）。
  - `anime_outline.wesl`：`{PRESET_GENSHIN, PRESET_ZZZ}` × 蒙皮/Morph 的 Bevy 内置 shader-def 组合（非蒙皮、蒙皮、Morph、蒙皮+Morph）。
  - `eyebrow_overlay.wesl`、`hair_mask.wesl`、`hair_shadow_proxy.wesl`：默认组合各 1 次。
  - `logc_lut.wesl`：`LOG_LUT_3D` 开/关各 1 次。
- 测试还需断言 `AnimeCharacterMaterial` 槽位/采样器 binding 数为 6/6（不新增第 7 张纹理），并与 `src/material/key.rs` 的 shader-def 名称表保持一致。
- 运行时离屏渲染验证（FND-06 的 GPU 像素测试及其余 GPU 测试）通过 `scripts/check.ps1 -Gpu` 运行；FND-03 已验证本机默认 Vulkan（RTX 4090）与 DX12 离屏渲染；缺少 Web/Mobile/Metal 实机环境时须在汇报中标注“需另行验证”。

## 8. 工具链与夹具协作边界

### 8.1 `hoyo-npr-tools`（`crates/hoyo-npr-tools/`，TOOL-01）

- CLI 名称固定为 `hoyo-npr-tools`，保留 `info` 与 `inspect-png <path>`；TOOL-01 新增冻结子命令：
  - `hoyo-npr-tools sdf-build --inputs <dir> --count <n> --out <png> [--blur <sigma>]`：读取按角度顺序命名的单侧阴影遮罩（默认 9 张，输入文件命名 `angle_<deg>.png` 或 `angle_<index>.png`，具体输入布局由 TOOL-01 文档冻结），输出 16 位单通道灰度 PNG（面部 SDF 阈值图）。
  - `hoyo-npr-tools texture-check --manifest <path> [--asset-root <dir>]`：按 [`asset_spec.md`](asset_spec.md) 第 4~5 节与第 9 节校验贴图、`.meta` 与 manifest；合法退出码 `0`，任一错误诊断退出码非 `0`，stdout 输出 JSON 诊断列表。
  - `hoyo-npr-tools texture-pack --spec <json> --out <png>`：按指定通道打包与 `ChannelSwizzle` 重映射生成线性贴图。
- 文件所有权：`src/main.rs`（clap 参数与输出）、`src/lib.rs`（可复用库 API）、`src/sdf.rs`、`src/texture.rs`；不依赖 Python/Blender，不改根 `Cargo.toml`/`Cargo.lock`。
- 输入/输出贴图规范以 [`asset_spec.md`](asset_spec.md) 为唯一依据；与运行时 `MAT-07` 诊断必须使用同一套硬约束表。

### 8.2 Blender 工具（`tools/blender/`，TOOL-02）

- 冻结脚本路径：`tools/blender/bake_smooth_normals.py`、`tools/blender/README.md`、`tools/blender/headless_selftest.py`。
- 脚本职责：自动三角化并拦截 N-gon；按位置焊接平均法线；转换到切线空间并按 [`asset_spec.md`](asset_spec.md) 第 6 节编码写入 glTF 自定义顶点属性 `_SMOOTH_NORMAL`（可选 `TexCoord1` 导出仅作兼容辅助，运行时唯一读取 `_SMOOTH_NORMAL`）；与 OUT-01 的运行时回退算法与测试夹具对齐。
- 本机无 Blender 5.2 时，TOOL-02 文档与汇报必须明确标注“需 Blender 5.2 环境另行验证”，不得虚报通过。

### 8.3 Golden 夹具与离线资产规范

- 夹具目录 `assets/fixtures/golden/`、manifest schema v1、程序化生成约束、`_SMOOTH_NORMAL` 编码、`extras`/`bevy_skein` 约定、`.meta` 模板与合规边界全部由 [`asset_spec.md`](asset_spec.md) 冻结。
- FND-04（静态 Golden 资产）与 FND-05（骨骼蒙皮 + Morph glTF 夹具、`_SMOOTH_NORMAL` 读取）交付物必须放在该目录并满足 manifest 与确定性校验；MAT-02 按 manifest / 材质 `hoyo_npr` extras 自动转换双预设材质，MAT-07 按同一规范表做运行时诊断；FND-04 不改 `README.md`。

## 9. 后续 Issue 引用索引

| Issue | 必须使用的本 ADR 契约 |
| --- | --- |
| FND-03 `#8` | 离屏渲染夹具默认相机约定（`Msaa::Off`、`Tonemapping::Linear`）、`AnimeCameraPreset`、`scripts/check.ps1 -Gpu`；已合入 `origin/main`（`d7c41db`），本机默认 Vulkan（RTX 4090）与 DX12 离屏渲染验证已通过 |
| FND-04 `#9` | `assets/fixtures/golden/`、[`asset_spec.md`](asset_spec.md) 第 8~10 节 |
| FND-05 `#10` | `_SMOOTH_NORMAL` 编码、`rigged_morph.gltf`、manifest mesh 条目 |
| FND-06 `#11` | `AnimeMaterialKey`、`AnimeCharacterMaterial` 6 槽绑定、WESL 路径、`tests/wesl_compile.rs` 矩阵 |
| FND-07 `#12` | `AnimeRenderSet`、`MeshPipeline` 布局复用、`StencilSupport` 三态回退 |
| MAT-01 `#13` | `AnimeCharacterMaterial` 字段、`#[bind_group_data(AnimeMaterialKey)]`、`ChannelSwizzle`、`AnimeMaterialConfig` |
| MAT-02 `#14` | `AnimeMaterialPreset`、`AnimePreset::parse`、`PackedMapBRole`、`hoyo_npr`/`skein` extras、Golden manifest |
| MAT-03 `#15` | `common/{math,lighting,ramp,sdf}.wesl`、`src/material/shading_ref.rs`、`AnimeDayNight` |
| MAT-04 `#16` | `GenshinClassic` 主着色、ILM/Ramp 通道语义（见资产规范）、`PRESET_GENSHIN` |
| MAT-05 `#17` | `ZzzHybridPbr` 主着色、Mix1/Mix0、MatCap 数组、`PRESET_ZZZ` |
| MAT-06 `#18` | `HeadDirectionTracker`、`AnimeFaceUniform`、`AnimeRigSyncPlugin`、`FaceSDF` 采样约定 |
| MAT-07 `#19` | `AssetDiagnosticCode`、`AssetDiagnostic`、`AnimeAssetDiagnosticEvent`、贴图硬约束表、`.meta` 模板 |
| MAT-08 `#20` | `examples/dual_preset.rs`、`AnimeCameraPreset`、Golden manifest 双预设材质 |
| OUT-01 `#21` | `src/assets/smooth_normals.rs`、`_SMOOTH_NORMAL` 编码与运行时回退 |
| OUT-02 `#22` | `AnimeCameraPreset`、`DEPTH_EDGE_LIGHT_ENABLED`、MSAA 冲突诊断 |
| OUT-03 `#23` | `AnimeOutlinePhase`、`AnimeRenderSet::Outline`、`Face::Front`、共享主 Pass 深度 |
| OUT-04 `#24` | `anime_outline.wesl`、`AnimeOutlineSettings`、`AnimeOutlineWeightChannel`、双预设描边着色 |
| OUT-05 `#25` | `examples/outline_lab.rs`、质量开关文档 |
| FACE-01 `#26` | `EyebrowOverlayPass`、`AnimeEyebrowOverlay`、`AnimeHairPart`、`StencilSupport`、`AnimeRenderSet::EyebrowOverlay` |
| FACE-02 `#27` | `HairMaskPass`、`AnimeHairPart`、`AnimeHairShadowProxy`、HAIR_SHADOW shader-def |
| FACE-03 `#28` | `AnimeCameraPreset.enable_contact_shadows`、面部自阴影屏蔽 |
| FACE-04 `#29` | `CharacterCloseupShadowPlugin`、`enable_character_posm`、质量档联动 |
| FACE-05 `#30` | `examples/face_lab.rs`、降级组合基线 |
| POST-01 `#31` | `AnimePostProcessPlugin`、`LogcLutPass`、`AnimeRenderSet::PostLogcLut`、`Tonemapping::Linear` |
| TOOL-01 `#32` | `hoyo-npr-tools` 子命令、贴图校验硬约束表 |
| TOOL-02 `#33` | `tools/blender/bake_smooth_normals.py`、`_SMOOTH_NORMAL` 导出约定 |
| PERF-01 `#34` | 6 纹理槽预算、`#[bindless]` 与非 bindless 一致性 |
| PERF-02 `#35` | `AnimeQualityPreset::{PcHigh, MobileMedium, WebLow}` 与第 6.2 节矩阵 |
| TOOL-03 `#36` | `Reflect`/`skein` 注册完整性、`src/dev/lookdev.rs`、`.meta` 模板文档 |
| DOC-01 `#37` | 本文、[`asset_spec.md`](asset_spec.md)、README 与验证状态收口 |

## 10. 最终验证状态与未决风险（DOC-01 收口）

M0–M4 全部 32 个 Issue 的实现已落地；冻结契约（类型名、6 贴图/6 采样器槽、渲染阶段顺序、Feature 语义与路径）在实现中保持不变。完整发布清单与 CI GPU 扩展方案见 [`release_checklist.md`](release_checklist.md)。

- **已实测（本机 Windows 11 / Vulkan / NVIDIA GeForce RTX 4090）**：
  - 驱动 `610.88`；`Depth32FloatStencil8 = true`、`Depth24PlusStencil8 = true`，`StencilSupport::probe_render_device` 选择 `Depth32FloatStencil8`；`AnimeFacePlugin` 统一装配五个面部子插件，`AnimeCharacterPlugin` 默认单次装配。
  - 主材质 bindless 路径已启用；强制走非 bindless 路径（`0/262144`）与 bindless 的差异已由 `tests/bindless_regression.rs` 在 GPU 门禁中验证。
  - M1 `dual_preset`（`m1_*`）、M2 `outline_lab`（`m2_*`）、M3 `face_lab`（`m3_*`）、M4 `quality_tiers`（`m4_tier_*`）基线均已在该后端生成，并通过串行 `.\scripts\check.ps1 -Gpu` 全量回归，零 wgpu validation error；画面输出覆盖三档质量降级与可区分性断言。
  - `.\scripts\check.ps1` 默认全量 CPU 门禁通过（fmt + clippy `-D warnings` + `--all-features` 测试）；`cargo tree -p bevy_hoyo_npr --edges normal` 确认普通库依赖树零 `bevy_winit` / `bevy_audio` / `bevy_ui`；`hoyo-npr-tools texture-check` 校验 Golden manifest 输出 `[]` 且退出码 `0`。
  - DX12 离屏冒烟通过（FND-03 历史实测，driver `32.0.16.1088`）；M4 三档基线未单独在 DX12 生成。
- **需另行验证（本机缺少对应环境，不得虚报通过）**：
  - Blender 5.2 headless 平滑法线烘焙脚本自测（`tools/blender/`；本机无 Blender 5.2 与可用 Python）。
  - `wasm32-unknown-unknown` 编译（本机未安装 target）与浏览器 WebGPU 运行时（`WebLow`、非 bindless 回退、`ANIME_STENCIL_UNSUPPORTED` 实机路径）。
  - Android/iOS 移动端实机（`MobileMedium`、代理发影）与 macOS/Metal 实机。
  - 无硬件软件回退后端（lavapipe/llvmpipe/SwiftShader 等）。
- **未决风险**：不同 GPU 后端的细微光栅化差异可能需要调整基线容差或重新生成基线；软件/移动/Web 后端上的 Depth-Stencil 格式与性能表现需在对应环境实测确认。
- 后续若发现 Bevy 0.20.1 API 细节与本文描述有出入，**不得静默偏离契约**：保持冻结的类型名、布局、顺序与语义不变，并在对应 Issue 中记录实现适配；若必须改变契约，先修订 ADR 并经负责人评审。
