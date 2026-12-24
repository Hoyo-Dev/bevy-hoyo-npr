# hoyo-npr-tools

`bevy_hoyo_npr` 的离线资产工具（CLI 名称固定为 `hoyo-npr-tools`），不依赖 Python / Blender，也不改动根 `Cargo.toml` / `Cargo.lock`。规范依据为 [`docs/asset_spec.md`](https://github.com/Hoyo-Dev/bevy-hoyo-npr/blob/main/docs/asset_spec.md) 与 [`docs/architecture.md`](https://github.com/Hoyo-Dev/bevy-hoyo-npr/blob/main/docs/architecture.md) §8.1。

## 子命令总览

```sh
hoyo-npr-tools info
hoyo-npr-tools inspect-png <path>
hoyo-npr-tools sdf-build --inputs <dir> --count <n> --out <png> [--blur <sigma>]
hoyo-npr-tools texture-check --manifest <path> [--asset-root <dir>]
hoyo-npr-tools texture-pack --spec <json> --out <png>
```

既有 `info`（输出包元数据 JSON，无子命令时为默认）与 `inspect-png <path>`（输出 `path`/`width`/`height` JSON）保持向后兼容。

退出码约定：

- 成功：`0`（`texture-check` 诊断数组为空时也为 `0`）。
- 参数 / IO / 解码 / 校验失败：非 `0`（当前实现为 `1`，错误信息写到 stderr；`texture-check` 仍会向 stdout 输出完整 JSON 诊断数组）。

---

## `sdf-build`：16 位面部 SDF 阈值图

```sh
hoyo-npr-tools sdf-build --inputs masks/ --count 9 --out face_sdf.png [--blur 1.0]
```

### 输入命名与布局约定（冻结）

- `--inputs <dir>` 中只识别文件名为 **`angle_<deg>.png`** 或 **`angle_<index>.png`** 的 PNG，其中 `<deg>` / `<index>` 为无符号十进制整数；其他文件被忽略。
- 所有匹配文件按数值后缀**升序**排序；若数值后缀重复（例如同时存在 `angle_0.png` 与 `angle_00.png`）报错。若匹配文件数量少于 `--count` 报错。
- `--count <n>` 指定使用的样本数，默认 `9`，最小为 `2`；按升序取前 `count` 张。
- 第 `0` 张对应正光（阈值归一化位置 `s = 0`），最后一张对应背光（`s = 1`），中间样本均匀分布在 `[0, 1]`。
- 所有输入必须尺寸一致，否则报错。
- 像素约定：灰度亮度（Rec. 709）`>= 128/255`（亮白）表示**阴影区域**，`< 128/255`（暗黑）表示受光区域。
- 支持 8/16 位灰度、RGB、RGBA，解码时统一归一化为 8 位 RGBA（灰度复制到 RGB，缺失 alpha 视为 255）。

### 算法

1. 对每张二值阴影遮罩用精确分离式欧氏距离变换（Felzenszwalb–Huttenlocher EDT）计算带符号距离场：阴影内为正（到最近受光像素的距离），受光区为负（到最近阴影像素的距离）；全亮/全暗图像使用常数幅值 `max(width, height)`。
2. 对每个像素沿角度样本扫描，在首次 `d_i < 0 <= d_{i+1}` 的相邻区间内线性插值过零点比例 `t = -d_i / (d_{i+1} - d_i)`，得到归一化阈值 `T = (i + t) / (count - 1)`；首张即阴影为 `0`，全程未进入阴影为 `1`。
3. 若给出 `--blur <sigma>`（有限非负数，`0` 等价于不模糊），对归一化阈值场做可分离高斯模糊（半径 `ceil(3*sigma)`，边缘钳位，核归一化）。
4. 量化到 `round(clamp(T, 0, 1) * 65535)`，输出 **16 位单通道灰度 PNG**（color type `0` / bit depth `16`，大端字节序）。

### 输出保证

- PNG 只包含 `IHDR`、`IDAT`、`IEND`，不写 `tIME`/`tEXt`/`gAMA`/`sRGB` 等非必要 chunk。
- 固定压缩级别/过滤器（`Compression::Fastest` + `NoFilter`），同一输入重复生成逐字节一致。
- 尺寸与输入一致；输出文件父目录会自动创建。

---

## `texture-check`：manifest / 贴图 / `.meta` 校验

```sh
hoyo-npr-tools texture-check --manifest assets/fixtures/golden/manifest.json
hoyo-npr-tools texture-check --manifest manifest.json --asset-root assets/fixtures/golden
```

- `--manifest <path>`：schema v1 的 `manifest.json`。
- `--asset-root <dir>`：可选，用于解析 manifest 中相对贴图路径；默认使用 manifest 所在目录。
- 校验贴图文件存在性、PNG `IHDR`（尺寸、通道数、位深、色彩空间）、manifest 声明、`.meta` 边车设置与 SHA-256，覆盖 `docs/asset_spec.md` §2~§5、§8~§9 的硬约束。

### 校验的 manifest schema（v1）

顶层键必须完整：

| 字段 | 约定 |
| --- | --- |
| `schema_version` | 整数 `1` |
| `fixture_id` | `"golden"` |
| `generator` | `"bevy_hoyo_npr.golden_fixture.v1"` |
| `seed` | 整数 `1196379204` |
| `meshes[]` | `{ id, path, attributes, primitives, features }`；`attributes` 必须含 `_SMOOTH_NORMAL`，`features` 仅允许 `skin`/`morph` |
| `textures[]` | 见下方 |
| `matcap_arrays[]` | `{ id, layers[], width, height, color_space, sampler, mipmaps, compression }` |
| `materials[]` | `{ id, source_material, preset, slots, config }` |

`textures[]` 条目字段：

- `id`（唯一字符串）、`path`（相对 POSIX 路径，禁止绝对路径、`\` 与 `..`）、`role`（`base_color` / `normal` / `genshin_ilm` / `genshin_metal_map` / `genshin_hair_spec` / `face_sdf` / `genshin_ramp_10row` / `zzz_mix1` / `zzz_mix0` / `zzz_ramp_5x5` / `matcap_layer`）、`width`、`height`。
- `png`: `{ "color_type": "rgba8" | "gray16", "bit_depth": 8 | 16, "channels": 4 | 1 }`。
- `color_space`: `"srgb"`（仅 `base_color`）或 `"linear"`（其余全部）。
- `sampler`: `{ "address_u", "address_v", "mag_filter", "min_filter", "mipmap_filter", "address_w"(可选) }`；地址值为 `clamp_to_edge`（或普通槽位可 `repeat`），过滤为 `linear`，Mipmap 禁止槽位为 `mipmap_filter: "nearest"`。
- `mipmaps`: 布尔值；Ramp / `FaceSDF` / MatCap 必须为 `false`。
- `compression`: `"none"` 或允许的块压缩标识；禁止压缩槽位出现任何非 `none` 值触发 `CompressionForbidden`。
- `sha256`: 64 位小写十六进制，必须等于 PNG 原始字节的 SHA-256。

校验规则摘要：

| 槽位 / 角色 | 硬约束 |
| --- | --- |
| `base_color` | 必须 64×64、sRGB、8 位、3/4 通道；压缩允许无压缩 / BC7 / ETC2 RGBA8 / ASTC 4×4，禁止 BC1/ETC2 RGB |
| `normal` | 必须 64×64、Linear、8 位、3/4 通道；允许无压缩 / BC5 / ETC2 RG8 / ASTC Linear，禁止 sRGB 与颜色压缩 |
| `genshin_ilm` / `zzz_mix1` | 必须 64×64、Linear、RGBA8、无压缩 |
| `genshin_metal_map` / `genshin_hair_spec` / `zzz_mix0` | 必须 64×64、Linear、RGBA8、无压缩 |
| `face_sdf`（`FaceSdf`） | 必须 64×64、**16 位单通道灰度 PNG（color type 0 / bit depth 16）**、Linear、无 Mipmap、`ClampToEdge`、无压缩 |
| `genshin_ramp_10row` | 必须 256×10、8 位 3/4 通道、Linear、无 Mipmap、`ClampToEdge`、无压缩 |
| `zzz_ramp_5x5` | 必须 256×25、8 位 3/4 通道、Linear、无 Mipmap、`ClampToEdge`、无压缩 |
| `matcap_layer` | 必须 64×64、RGBA8、Linear、无 Mipmap、`ClampToEdge`、无压缩；同数组各层尺寸一致，层数 `1..=8` |

`.meta` 边车：

- 路径为 `<png 路径>.meta`，按 Bevy 0.20 `ImageLoaderSettings` RON 文本解析以下字段：`is_srgb`、`address_mode_u/v/w`、`mag_filter`、`min_filter`、`mipmap_filter`、`lod_max_clamp`、`expand_grayscale`、`texture_format`。
- 与 manifest 的 `color_space` / `sampler` 逐项一致；模板 A（`face_sdf` / Ramp / MatCap）要求 `mipmap_filter: Nearest`、`lod_max_clamp: 0.0`、三个轴 `ClampToEdge`、`expand_grayscale` 仅 `face_sdf` 为 `false`（其余为 `true`）。
- 缺失或无法解析的 `.meta` 报 `InvalidConfig`。

材质校验：

- `preset` 仅允许 `GenshinClassic` / `ZzzHybridPbr`，否则 `UnknownPreset`。
- `config` 字段与 `AnimeMaterialConfig` 序列化一致；`swizzle_packed_map_a/b` 通道仅允许 `R/G/B/A/One/Zero`；`matcap_layers` 必须为 `1..=8` 且不超过所绑定数组实际层数；`ramp_shadow_range` 必须 `> 0.003` 且有限；非法字段/枚举/未知字段报 `InvalidConfig`。
- `packed_map_b_role`（允许 `Auto`，按 `docs/architecture.md` 解析）与预设/部位不兼容（如 Genshin + `Mix0`）或 Genshin 绑定有效 `matcap_array` 报 `UnsupportedSlotRole`。
- 必需槽位缺失（`base_color`、`packed_map_a`、`ramp_lut`、ZZZ 的 `normal`、按角色必需的 `packed_map_b`）报 `MissingSlot`；槽位引用不存在的 texture/matcap id 或角色不匹配报 `InvalidConfig`。

### stdout JSON 诊断格式

stdout 始终输出 JSON 数组（合法输入为 `[]`），元素字段对齐 `AssetDiagnostic`：

```json
[
  {
    "code": "ColorSpaceMismatch",
    "asset": "textures/face_sdf.png",
    "slot": "PackedMapB",
    "material": null,
    "message": "'.meta' is_srgb=true but role 'face_sdf' requires is_srgb=false"
  }
]
```

`slot` 取值为 `BaseColor` / `Normal` / `PackedMapA` / `PackedMapB` / `RampLut` / `MatcapArray` 或 `null`；`material` 为材质 id 或 `null`。诊断码字符串固定为：

`ColorSpaceMismatch`、`MipmapForbidden`、`AddressModeNotClamp`、`CompressionForbidden`、`BitDepthMismatch`、`ChannelCountMismatch`、`DimensionMismatch`、`MissingSlot`、`UnsupportedSlotRole`、`UnknownPreset`、`InvalidConfig`。

合法 manifest 退出码 `0`；数组非空时退出码 `1`。

---

## `texture-pack`：多源通道打包与 `ChannelSwizzle`

```sh
hoyo-npr-tools texture-pack --spec pack.json --out packed.png
hoyo-npr-tools texture-pack --spec '{"width":1,"height":1,"channels":{"r":0,"g":1,"b":0.5,"a":"One"}}' --out const.png
```

- `--spec <json>`：JSON 配置文件路径；若参数以 `{` 开头则直接作为内联 JSON 解析。
- 文件形式 spec 内的相对输入路径相对于 **spec 文件所在目录**；内联 spec 的相对路径相对于当前工作目录。
- 输出为确定性、无损（无块压缩）的 **RGBA8 线性 PNG**（只写 `IHDR`/`IDAT`/`IEND`，固定压缩级别与过滤器，色彩空间由使用方按 Linear 解释）。

### spec JSON schema

```json
{
  "width": 64,
  "height": 64,
  "inputs": [
    { "id": "ilm", "path": "textures/genshin_ilm.png" },
    { "id": "mask", "path": "textures/mask.png" }
  ],
  "channels": {
    "r": { "input": "ilm", "channel": "R" },
    "g": { "input": "ilm", "channel": "G" },
    "b": { "input": "mask", "channel": "R" },
    "a": { "constant": 1 }
  },
  "swizzle": { "r": "R", "g": "G", "b": "B", "a": "A" }
}
```

- `inputs`（也可写作 `sources`）：最多 **4** 张源 PNG；形式为 `{id, path}` 数组或 `{ "<id>": "<path>" }` 映射。源 PNG 解码为 RGBA8（灰度复制到 RGB，缺失 alpha 视为 255）。所有源尺寸必须一致，否则报错。没有源输入时必须显式提供 `width`/`height`。
- `width` / `height`（可选）：显式输出尺寸，必须同时给出且与所有源尺寸一致。
- `channels`：必需对象，必须包含 `r`、`g`、`b`、`a` 四个键（大小写不敏感）。每个通道表达式支持：
  - 数值常量：有限数且在 `[0, 1]` 内（如 `0`、`1`、`0.5`）；
  - 字符串：`"One"` / `"Zero"`，或当只有一个源输入时直接写 `"R"` / `"G"` / `"B"` / `"A"`；
  - 对象 `{ "constant": <number> }`（别名 `value`）；
  - 对象 `{ "input": "<id>", "channel": "R" | "G" | "B" | "A" | "One" | "Zero" }`（别名 `"source"` / `"swizzle"`）。
- `swizzle`（可选，默认恒等 `{r:R, g:G, b:B, a:A}`）：对 `channels` 生成的原始 RGBA（`[0,1]` 浮点）应用 `ChannelSwizzle`，字段值为 `R`/`G`/`B`/`A`/`One`/`Zero`；也可写成四元素数组 `["R","G","B","A"]`。`One` 输出 `1.0`（255），`Zero` 输出 `0.0`（0）。
- 最终输出值按 `round(clamp(v, 0, 1) * 255)` 量化。

错误情况（均以非 `0` 退出码失败并输出 stderr 信息）：源尺寸不一致、spec 尺寸与源不符、输入文件缺失/无法解码、超过 4 个源、重复/未知输入 id、非法或缺失通道名、非法 `ChannelSwizzle`、常量越界、全常量模式未提供尺寸、JSON 无法解析。

---

## 本地验证

```powershell
cargo fmt --all -- --check
cargo clippy -p hoyo-npr-tools --all-targets -- -D warnings
cargo test -p hoyo-npr-tools
```

单元测试使用临时目录合成输入并断言已知输出数值：覆盖 16 位灰度 PNG 头/像素值、确定性逐字节一致、`angle_<n>.png` 命名与模糊、错误输入；`texture-check` 的合法/非法 manifest、PNG、`.meta`、SHA-256 与各诊断码；`texture-pack` 的通道打包、`ChannelSwizzle`、`One`/`Zero` 常量与错误处理。
