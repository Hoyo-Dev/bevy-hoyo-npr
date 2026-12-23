# `skein` Feature：glTF `extras.skein` 与 `BEVY_skein` 组件注入

状态：**TOOL-03 落地**。契约来源见 [`asset_spec.md`](asset_spec.md) §7.2 与 [`architecture.md`](architecture.md) §2.1 / §6.3。

## 启用方式

`bevy_skein = "0.7.0"` 是根 `Cargo.toml` 中的可选依赖，默认 Feature 不启用：

```powershell
# 仅启用 skein
cargo test --features skein

# 与 Look-Dev 调试面板共存（全量门禁 `--all-features` 即此组合）
cargo test --all-features
```

- `AnimeAssetPlugin` 在检测到 Bevy 的 `GltfExtensionHandlers` 资源（即应用已添加 `GltfPlugin`）且尚未添加时，安装 `bevy_skein::SkeinPlugin { handle_brp: false }`。
- 即使 `skein` Feature 构建了 `bevy_skein` 的 `brp` 依赖，本插件始终以 `handle_brp = false` 安装，**不**注册 `RemotePlugin` / `RemoteHttpPlugin` / BRP 端点。
- 默认 Feature（`default = []`）不编译 `bevy_skein`，不安装 `SkeinPlugin`，不解析 `extras.skein`，**零 BRP 副作用**；所有组件类型的 `Reflect` 与 `#[reflect(Component)]` 注册仍在默认 Feature 完成，避免切换 Feature 时出现注册差异。
- 与 `dev` Feature 共存时（`--all-features`），`AnimeLookDevPlugin` 只补充自身资源和系统，不重复注册组件类型。

## glTF 节点 `extras.skein` 写法

`bevy_skein 0.7.0` 从节点（实体）的 `extras["skein"]` 读取**数组**，每个元素是 `{ "<完整反射类型路径>": { 字段... } }`，在场景生成时通过 `ReflectDeserializer` 实例化并注入实体：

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

- 标记型单元结构体序列化为 `{}`。
- `AnimeOutlineSettings` 字段使用 Rust snake_case 字段名；`vertex_color_weight` 取 `"Auto" | "VertexColorAlpha" | "VertexColorRed"`。
- `HeadDirectionTracker` 含 `Entity` 引用，**不得**写入 glTF extras；在头骨节点挂 `AnimeHeadBoneTag`，运行时由 `AnimeRigSyncPlugin` 解析并自动插入 `HeadDirectionTracker`。

## `BEVY_skein` 扩展写法（材质/网格/节点）

`bevy_skein 0.7.0` 通过 glTF 扩展 `"BEVY_skein"` 读取 `components` 数组，可用于注入 `AnimeMaterialPreset` 等材质级组件：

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

材质配置字段与枚举字符串形态与 [`asset_spec.md`](asset_spec.md) §7.1 完全一致；优先级为 manifest 显式条目 > glTF 材质 `extras.hoyo_npr` >（`skein` 下）材质扩展组件。

## 已注册完整类型路径列表

以下类型路径在 `AnimeCharacterPlugin::build`（以及 `AnimeAssetPlugin::build`）中统一注册，均含 `ReflectComponent`，其中所有 `Default` 类型同时提供 `ReflectDefault`：

- `bevy_hoyo_npr::components::AnimeOutline`
- `bevy_hoyo_npr::components::AnimeEyebrowOverlay`
- `bevy_hoyo_npr::components::AnimeHairPart`
- `bevy_hoyo_npr::components::AnimeHairShadowProxy`
- `bevy_hoyo_npr::components::AnimeHeadBoneTag`
- `bevy_hoyo_npr::components::AnimeOutlineSettings`
- `bevy_hoyo_npr::components::AnimeMaterialPreset`

以上 7 个即 `extras.skein` / `BEVY_skein` 在 Golden 夹具与资产规范中允许出现的全部可实例化类型路径；`tests/reflect_registry.rs` 在 `#[cfg(feature = "skein")]` 下断言它们全部存在 `ReflectComponent` + `ReflectDefault`，并核对夹具中出现的类型路径无遗漏。

其他公开类型（同样完成 Reflect 注册，供面板/序列化/检查器使用）：

- 组件：`bevy_hoyo_npr::components::HeadDirectionTracker`、`bevy_hoyo_npr::config::AnimeCameraPreset`、`bevy_hoyo_npr::config::AnimeQualityPreset`
- 资源：`bevy_hoyo_npr::config::AnimeDayNight`、`bevy_hoyo_npr::config::AnimeQualityPreset`
- 配置与枚举：`bevy_hoyo_npr::preset::AnimePreset`、`bevy_hoyo_npr::preset::AnimePresetKey`、`bevy_hoyo_npr::config::AnimeMaterialConfig`、`bevy_hoyo_npr::config::ChannelSwizzle`、`bevy_hoyo_npr::config::SwizzleChannel`、`bevy_hoyo_npr::config::PackedMapBRole`、`bevy_hoyo_npr::config::AnimeMaterialKind`、`bevy_hoyo_npr::config::AnimeOutlineWeightChannel`、`bevy_hoyo_npr::config::AnimeTextureSlot`

## 已知约束与验证

- 本机 `cargo test --features skein` 的 glTF extras 实例化测试位于 `tests/gltf_conversion.rs`（已有）。
- 新增的 Reflect 完整性测试 `tests/reflect_registry.rs` 为纯 CPU 测试，不标 `#[ignore]`，随默认与 `--all-features` 门禁运行。
