# 基于 Bevy 0.20 构建《原神》与《绝区零》风格角色渲染插件的完整架构方案与风险剖析

要在 Bevy 引擎中复刻《原神》与《绝区零》（ZZZ）的角色渲染效果，最务实的工程路线是构建一套**基于 Bevy 0.20 渲染架构的统一双预设插件（Unified Dual-Profile NPR Plugin）**，而非将两款游戏强行揉合进同一个僵硬的 Shader。具体而言，插件应采用“**公共底层管线 + 双着色预设（****`GenshinClassic`** **与** **`ZzzHybridPbr`****） + 配套离线资产工具链**”的三层架构：底层完全复用 Bevy 0.20 的 `Core3d` 系统化渲染调度（Render-Graph-as-Systems）、`DepthPrepass`/`NormalPrepass`、WESL 着色器模块、`SkinUniforms`/Morph Targets 蒙皮管线以及 `FullscreenMaterial` 后处理框架 ；上层通过通道打包的自定义 `Material` 与专属多 Pass 渲染阶段（Render Phase），分别驱动《原神》的纯风格化 ILM/Ramp 模型与《绝区零》的半 PBR 风格化 GGX/MatCap 模型 。

在立项前必须直面三个足以决定项目成败的核心风险与难点：**第一，Bevy 核心 3D 管线原生缺乏模板缓冲（Stencil Buffer）支持**——截至 Bevy 0.20，`CORE_3D_DEPTH_FORMAT` 仍硬编码为 `Depth32Float`，这使得二次元角色标志性的“眉眼透发”和精细化刘海投影无法像 Unity URP 那样零成本通过单 Pass 模板测试实现，必须依赖独立 Depth/Stencil 缓冲的自定义渲染阶段或引擎 Patch 。**第二，Bevy 0.19–0.20 处于渲染底层剧烈演进期**——面向相机的传统 `RenderGraph` 节点已被废弃并全面转向 ECS 调度系统，着色器预处理器 `naga_oil` 已被彻底移除并替换为 WESL，同时自定义材质默认回退至 CPU 驱动渲染，且面临 `wgpu` 单阶段 16 张采样纹理上限与 MSAA/Prepass 跨平台冲突 。**第三，米哈游系角色渲染是着色器逻辑与美术资产/离线数据烘焙深度耦合的系统工程**——脱离切线空间平滑法线烘焙、面部 SDF 阴影阈值图生成、多行无压缩 Ramp LUT 制作以及 Blender 到 glTF 的自定义顶点属性桥接，任何纯代码 Shader 都难以还原其画面质感 。

---

## 一、目标风格解构：《原神》与《绝区零》的技术共性与代际差异

虽然《原神》与《绝区零》均构建于高度定制化的 Unity 渲染管线之上 ，且在角色造型表现层面都遵循“二分明暗美学 + 面部 SDF + 动态宽幅描边 + 风格化后处理”的系统化工程思路 ，但两款作品在材质表现力与着色数学上存在显著的代际演进。理解这种差异是设计 Bevy 插件材质抽象层的前提。

需要特别说明信息来源的边界与局限：下表及后文引用的两款游戏具体通道布局与着色公式均源自技术社区的逆向剖析与着色器复现博客（而非米哈游官方公开源码）；尤其是《绝区零》公测版本引入了反截帧机制导致 RenderDoc 捕获为空帧 ，因此表中关于《绝区零》的细节依据来自技术博客对其早期测试版本的逆向分析（更新至 2026 年 1 月），且其面部 SDF、鼻线动态显隐与边缘光的精确原厂公式目前在公开技术社区中尚缺乏完整实证 。基于现有可核实的社区逆向资料，两款游戏的核心渲染差异对照如下：

| **技术维度** | **《原神》（纯风格化 NPR 范式，社区逆向还原）** | **《绝区零》（混合风格化 PBR 范式，测试版逆向还原）** | **Bevy 插件抽象层统一策略** |
| --- | --- | --- | --- |
| **贴图打包规范** | `Diffuse` + `LightMap`（ILM：R 高光强度或金属度、G 阴影 AO、B 高光形状/阈值、A 材质分区 ID）+ `Ramp` + `MetalMap` | `BaseColor` + `NormalMap` + `Mix1`（R ShadingID、G Metallic、B SpecularMask）+ `Mix0`（G Roughness、B 复合 MatCap/自发光遮罩）+ `MatCap`（`Texture2DArray`） | 统一将主材质限制在 5–6 张核心纹理槽位内，通过枚举切换通道解包函数并支持可配置通道重映射 |
| **漫反射与明暗过渡** | 高度脱离环境光，由 Half-Lambert + `LightMap.g * vColor.r` 索引 10 行 Ramp（上 5 行白天暖影，下 5 行夜晚冷影） | 按 `ShadingID` 映射 5 组 5 层级 Ramp 曲线（共 25 组参数），且 `MatCap` 先按 `MatCapMask` 混入 `BaseColor` 后再乘以 Ramp | 抽象 `RampLookup` 接口，支持 2D 纹理 LUT（昼夜插值）与多 ID 曲线图集采样 |
| **高光与金属质感** | 非金属采用硬边裁切 Blinn-Phong；金属依赖视角空间 `MetalMap` 映射 | 引入风格化 GGX 变体与物理 \$F_0\$，结合 `Roughness`、`SpecularMask` 与 `Ramp` 调制；丝袜/皮革叠加各向异性与 `MatCap` 阵列 | 通过 WESL `@if` 管线特化分支切换 Blinn-Phong 与风格化 GGX，避免运行时分支开销 |
| **头发高光** | 依赖专属头发高光贴图驱动 | 定制解析式高光公式 `min(1.0, 0.16666 / NoH2) * saturate(NoL * 0.75 + 0.25)` | 独立的 `Hair` 着色模式分支，同时兼容贴图遮罩与解析式高光 |
| **描边法线与着色** | 平滑法线写入切线或 UV/顶点色，顶点色 Alpha 控制粗细，结合相机 FOV 与视空间深度做等宽补偿；按 `LightMap.a` 查表赋予 5 组固定描边色 | 切线空间平滑法线编码进 `TexCoord1` 两通道，顶点色 R 控制外扩权重；片元端在 HSV 空间依据 `BaseColor - Metallic` 的饱和度/明度差（S-V）与 `NoL` 动态压暗着色 | 统一将切线空间平滑法线打包为自定义顶点属性（或 `TexCoord1`），描边着色支持“ID 查表”与“动态 HSV”双模式 |
| **色调映射与色彩管理** | Linear 空间计算，规避高饱和色偏，配合风格化 Bloom 与定制色阶控制 | 在 **LogC 色彩空间**内应用 LUT 进行调色与色调映射，避免标准 ACES 导致二次元高饱和色彩发灰与色相偏移 | 禁用默认 ACES，通过 `FullscreenMaterial` 实现 LogC 空间 LUT 或切换至 `Tonemapping::Linear` / 中性映射曲线 |

为了清晰呈现两种范式在底层数据打包和数值映射上的核心差异，下方规格看板将《原神》与《绝区零》的贴图通道布局、《绝区零》`Mix0.B` 通道的双遮罩分段解包函数，以及动态 HSV 描边的 S-V 明度衰减规律整合为同一视图。

从架构视角审视上述差异，最值得关注的工程启示在于**通道复用与采样精度**。在《原神》体系中，社区不同版本的逆向还原对 `LightMap` 各通道的定义存在局部出入（例如部分解析将 R 通道归为金属强度，部分着色器直接将其作为高光强度乘子）；而在《绝区零》体系中，为了在有限纹理槽位内同时容纳金属度、粗糙度、MatCap 遮罩与自发光遮罩，直接在 `Mix0.B` 通道上做了以 `0.2` 为界的分段编码 。这一设计对 Bevy 插件提出了两项刚性约束：首先，辅助贴图（`LightMap`、`Mix0`、`Mix1`）的色彩空间必须强制为线性（关闭 sRGB）并警惕块压缩带来的通道串扰，否则 `0.2` 阈值附近的压缩误差会让原本使用 MatCap 的区域错误触发自发光 ；其次，插件应在 Rust 侧提供“通道重映射配置（Channel Swizzle）”而非硬编码特定项目的贴图布局，从而兼容开源测试资产与商业美术规范。

---

## 二、插件整体架构与 Bevy 0.20 渲染管线设计

截至 2026 年 12 月，Bevy 的最新稳定版本为 **Bevy 0.20**（2026 年 10 月发布，最新补丁版本为 0.20.1）。如果开发者参考的是 Bevy 0.14–0.18 时代的旧教程或早期开源 NPR 插件（如停留在 0.14 的 `bevy_toon_shader`），会发现底层渲染扩展方式已经发生根本性变革 。因此，本方案严格锚定 Bevy 0.20 的现代基础设施构建。

### 2.1 Bevy 0.20 核心技术选型与关键变更适配

搭建插件骨架时，必须优先适配 Bevy 0.19 与 0.20 引入的三项重大底层架构变更。

首先是**全面采用 Render-Graph-as-Systems 替代旧版相机** **`ViewNode`**。Bevy 0.19（PR #22144）移除了面向相机的传统 `RenderGraph` 节点 API，所有面向 3D 相机的渲染 Pass 均改为运行在渲染世界 `Core3d` 调度器中的常规 ECS 系统（非相机任务仍保留在 `bevy::render::renderer::RenderGraph` 调度器中），通过 `ViewQuery` 与 `RenderContext` 访问视角纹理并记录渲染命令，并相对 `Core3dSystems` 集合（如 `Core3dSystems::Prepass`、`Core3dSystems::MainPass`、`Core3dSystems::PostProcess`）进行排序 。特别需要注意的是，Bevy 0.20 中 `Render`、`RenderGraph` 和 `Core3d` 集合采用了弱排序（`chain_weak`）机制：如果自定义渲染系统严格依赖前序系统的完成状态，必须显式声明 `.after(...)` 与 `.before(...)` 。

其次是**原生使用 WESL 编写着色器**。Bevy 0.20 彻底移除了 `naga_oil` 预处理器和 GLSL 支持，将 WESL（`.wesl`）设为常驻着色器格式 。以往的 `#import`、`#ifdef` 与 `#{DEF}` 均需改写为文件顶部的 `import ...;`、`@if(X)` 与 `constants::DEF` 。社区维护的 `bevy_shader_mtoon` 已于 2026 年 10 月发布 0.5.0 版本并完成了对 Bevy 0.20 与 WESL 的适配（核心规模约 532 行代码），可作为 Bevy 0.20 风格化材质 WESL 组织的直接参考 。

第三是**实现独立的自定义** **`Material`****，而非继承** **`ExtendedMaterial<StandardMaterial>`**。虽然 `ExtendedMaterial` 便于在 PBR 材质上叠加特效，但《原神》与《绝区零》的角色光照几乎完全重写了漫反射、高光、阴影接收与环境光逻辑 。继承 `StandardMaterial` 不仅会带来冗余的 PBR 计算，还会严重挤压纹理绑定槽位——Bevy 官方特性文档明确指出，在 `StandardMaterial` 中启用各向异性或多层材质纹理存在突破旧款及中低端 GPU 单阶段全局纹理上限的风险 。因此，插件应当直接实现独立 `Material` Trait，底层复用 `MeshPipeline` 的视图、网格、`SkinUniforms` 与 Morph 绑定布局，并通过在 `AsBindGroup` 上标注 `#[bindless]` 接入 Bevy 的 GPU 驱动渲染与批处理管线 。

### 2.2 插件模块划分与多 Pass 渲染流

建议将插件拆分为五个高内聚、可按需开关的内部子插件（可统一打包为单个 Crate `bevy_hoyo_npr`）：

| **子插件模块** | **运行世界与阶段** | **核心职责与关键 Bevy 0.20 接口** |
| --- | --- | --- |
| **`AnimeAssetPlugin`** | Main World（启动/资产加载） | 通过 `GltfPlugin::add_custom_vertex_attribute` 注册自定义平滑法线顶点属性 ；提供测试模型的运行时平滑法线回退生成；校验 Ramp、SDF 与遮罩贴图是否误开启 sRGB、Mipmap 或压缩 |
| **`AnimeRigSyncPlugin`** | Main World (`PostUpdate`) → Extract | 追踪角色头部骨骼（Head Bone）的 `GlobalTransform`，每帧提取头部前向与右向世界向量写入 `AnimeFaceUniform`，并提取至渲染世界 |
| **`AnimeMaterialPlugin`** | Main / Render World (`MainPass`, `Prepass`) | 注册 `AnimeCharacterMaterial`（支持 `GenshinClassic` 与 `ZzzHybridPbr` 管线特化），实现主着色器与自定义 `prepass_fragment_shader` 以正确写入 `DepthPrepass`、`NormalPrepass` 与阴影深度图 |
| **`AnimeMultiPassPlugin`** | Render World (`Core3d`) | 在 `Core3d` 调度器中注入背面外扩描边阶段、轻量头发 Mask 阶段（用于发影）、可选角色特写阴影阶段以及独立 Depth/Stencil 眉眼透发阶段 |
| **`AnimePostProcessPlugin`** | Render World (`Core3dSystems::PostProcess`) | 基于 `FullscreenMaterialPlugin` 在内置 Tonemapping 之前执行 LogC 空间 3D LUT 调色，并提供相机一键配置套件（挂载 `DepthPrepass`、`NormalPrepass`、`Tonemapping::Linear` 与可选 `ContactShadows`） |

下方架构图完整展示了上述模块在 Bevy 0.20 主世界（Main World）与渲染世界（Render World）之间的数据流动，以及 `Core3d` 多 Pass 的显式执行顺序。

这一架构的核心优势在于将引擎耦合度控制在最小边界内：所有常规场景物体（地形、建筑、PBR 道具）继续走 Bevy 原生 `StandardMaterial` 与标准 `MainPass`，而挂载了 `AnimeCharacterMaterial` 及自定义标记组件（如 `AnimeOutline`、`AnimeEyebrowOverlay`、`AnimeHairPart`）的角色网格会自动分流至风格化多 Pass 队列中，无需修改 Bevy 源码即可实现角色与场景的无缝共处。

---

## 三、核心渲染模块详细实现方案

### 3.1 双预设着色模型与纹理槽位预算控制

在 `wgpu` 跨平台规范下，单着色器阶段默认的最大采样纹理数量上限为 **16 张** 。由于 Bevy 的 3D 视图绑定组（Bind Group 0）已经占用了级联阴影图、环境贴图、光照集群以及 Prepass 深度/法线纹理等多个槽位，留给单个自定义材质的纹理预算相当紧绷，工程上必须严格控制在 **5–6 张** 以内并复用公共 `Sampler`。为此，`AnimeCharacterMaterial` 可采用如下紧凑槽位布局：

1. `base_color_tex`（sRGB）：基础漫反射色图（Alpha 通道可复用为透明裁切或局部特效遮罩）。
2. `normal_tex`（Linear）：切线空间法线贴图（`GenshinClassic` 可选，`ZzzHybridPbr` 标配）。
3. `packed_map_a`（Linear）：在《原神》预设中作为 `LightMap`（ILM）；在《绝区零》预设中作为 `Mix1`（R = ShadingID、G = Metallic、B = SpecularMask）。
4. `packed_map_b`（Linear）：在《原神》预设中复用为 `FaceSDF`（面部）、`MetalMap`（金属）或 `HairSpec`（头发）；在《绝区零》预设中作为 `Mix0`（G = Roughness、B = MatCap/Emissive 复合遮罩）。
5. `ramp_lut_tex`（Linear、无压缩、无 Mipmap、Clamp 寻址）：存放 10 行昼夜 Ramp（原神）或 5 ID × 5 层级 Ramp 图集（绝区零）。
6. `matcap_array_tex`（`Texture2DArray`，可选）：专门承载《绝区零》皮革、金属、丝袜等多层 MatCap，多张材质仅消耗 1 个纹理绑定槽位 。

在着色计算阶段，通过管线特化 Key（`MaterialPipelineKey`）在 WESL 中以 `@if(PRESET_GENSHIN)` / `@if(PRESET_ZZZ)` 进行静态编译分流，避免运行时动态分支开销。

在 **`GenshinClassic`** **预设**（参考社区逆向复现着色器 ）中，阴影权重结合 `LightMap.g`、顶点色 R 通道与兰伯特项计算：

$$\text{SWeight} = (\text{LightMap}.g \times \text{vColor}.r + \text{HalfLambert}) \times 0.5 + 1.125$$

随后计算横向查表坐标 \$\\text{rampValue} = \\text{HalfLambert} \\times (\\frac{1.0}{\\text{RampShadowRange}} - 0.003)\$（实践中需将其钳位在略小于 `1.0` 的安全区间，刻意避开贴图最右侧边缘以防止采样精度引发黑线 ），再按 `LightMap.a` 与全局昼夜权重定位到 10 行 Ramp 对应行的中心 V 坐标（例如 `0.95`、`0.85` 等，避免相邻行渗色）。非金属高光采用硬边裁切 Blinn-Phong 模型，金属部分则叠加视角空间 `MetalMap` 采样 ：

$$\text{spec} = \text{step}\!\left(1.0 - \text{LightMap}.b,\ \max(\mathbf{N} \cdot \mathbf{H},\ 0)^{\text{Shininess}}\right)$$

$$\text{SpecularColor} = \text{LightSpecColor} \times \text{SpecMulti} \times \text{LightMap}.r \times \text{spec}$$

在 **`ZzzHybridPbr`** **预设**（参考测试版逆向技术解析 ）中，片元端首先按阈值 `0.2` 从 `Mix0.b` 解包出双遮罩：\$\\text{MatCapMask} = B \< 0.2 \\ ?\\ \\text{saturate}(B \\times 5.1) : 0\$ 与 \$\\text{EmissiveMask} = \\text{saturate}((B - 0.2) \\times 1.25)\$ 。接着将视角空间法线映射采样 `MatCap` 阵列（例如丝袜材质通常采用第 3 层 MatCap 并施加 `scale = 0.5, offset = 0.5` 的左下角区域采样）混入基础色：

$$\text{BlendedBase} = \text{lerp}(\text{BaseColor},\ \text{BaseColor} \times \text{MatCap} \times \text{MatCapTint},\ \text{MatCapMask})$$

高光计算引入物理 \$F_0 = \\text{lerp}(0.04, \\text{BaseColor}, \\text{Metallic})\$ 与风格化几何调制因子 \$G = \\text{saturate}(\\mathbf{N} \\cdot \\mathbf{L} \\times 0.75 + 0.25)\$，结合 GGX 法线分布项 \$D\$ 与粗糙度生成硬朗可控的风格化高光区 ：

$$\text{SpecularArea} = \frac{(D - (1 - \text{Roughness})) \times G}{\text{Roughness}^2}$$

$$S = \max(\text{SpecularArea},\ 0) \times \text{SpecularMask} \times \text{UserSpecularColor} \times F_0 \times \text{Ramp}$$

对于头发部位，则切换为解析式高光 \$\\text{HairSpec} = \\min(1.0, \\frac{0.16666}{(\\mathbf{N} \\cdot \\mathbf{H})^2}) \\times \\text{saturate}(\\mathbf{N} \\cdot \\mathbf{L} \\times 0.75 + 0.25)\$ ，最终叠加按 `ShadingID` 查表的自发光贡献。

### 3.2 面部核心系统：SDF 阴影、刘海投影与“眉眼透发”

二次元角色的视觉焦点集中在面部，常规 3D 顶点法线光照在鼻梁与眼窝处极易产生生硬的三角脏影 。插件需要协同构建三个相互配合的面部子机制。

#### 面部 SDF 动态阴影（Head-Bone Driven SDF）

主世界的 `AnimeRigSyncPlugin` 为角色挂载 `HeadDirectionTracker` 组件并绑定至头部骨骼实体，每帧在骨骼变换更新后提取头部世界空间前向向量 \$\\mathbf{F}\$ 与右向向量 \$\\mathbf{R}\$。在面部 WESL 着色器中，首先将主光方向 \$\\mathbf{L}\$ 投影至角色局部水平面（压平相对头部的垂直分量，思路同社区复现中的 `_FixLightY = 0`），防止俯仰顶光在面部制造恐怖谷阴影 。若美术需要微调光影角度以错开刘海与面部阴影的交错，**切忌直接对采样得到的 SDF 阈值加减常数偏移**（这会在阴影滑入边缘时引发突变跳变），正确做法是在 XZ 水平面上构建二维旋转矩阵对光照方向做平滑偏转 。随后依据 \$\\mathbf{R} \\cdot \\mathbf{L} > 0\$ 判断光照来自左侧或右侧，动态水平翻转贴图 U 坐标采样 SDF 阈值图，将归一化点积 \$(-\\mathbf{F} \\cdot \\mathbf{L} + 1.0) \\times 0.5\$ 与阈值做软边界比较，并用结果驱动皮肤 Ramp 查表 。

#### 刘海投射在面部的清晰阴影（Hair Shadow on Face）

依赖常规级联阴影图（CSM）投射刘海阴影会产生严重锯齿与自阴影穿帮 。插件应提供双模式实现供项目按需取舍：默认推荐使用**屏幕空间深度偏移投影**——在 `Core3dSystems::Prepass` 之后追加一个极轻量的 `R8Unorm` 头发 Mask 通道仅绘制前发网格，面部片元着色时沿主光在视空间的投影方向偏移屏幕 UV 并结合 `DepthPrepass` 采样，若偏移处命中头发且深度更靠近相机，则直接将当前面部片元压入阴影 Ramp，无需修改美术模型即可获得锐利影边 ；同时提供\*\*半透明代理网格（Hair Shadow Proxy）\*\*作为高阶艺术可控选项，允许美术在刘海下方放置共享同一套骨骼蒙皮的阴影面片，在专属 Pass 中仅对面部叠加正片叠底阴影 。

#### 眉眼/睫毛穿透刘海（Eyebrows/Eyes Over Bangs）

这是在 Bevy 引擎中复刻米哈游风格时**最具挑战性的技术难点**。在 Unity URP 中，通行做法是让刘海向模板缓冲写入掩码、眉眼进行模板测试并强制背面剔除（仅正面生效，避免从角色后脑勺看到穿透的眉毛）。然而截至 Bevy 0.20，主 3D 管线的深度缓冲格式 `CORE_3D_DEPTH_FORMAT` 仍硬编码为不含模板通道的 `Depth32Float` 。在不 Fork 引擎源码的前提下，工程上最稳妥的方案是参考 `bevy_mod_outline` 的独立缓冲思路 ，在 `Core3d` 调度器中紧随 `MainPass` 之后插入一个专用的 `EyebrowOverlayPass`：插件为相机维护一张随分辨率缩放的独立 Depth-Stencil 纹理（运行时探测硬件支持，桌面端优先 `Depth32FloatStencil8`，移动端回退 `Depth24PlusStencil8`）。该 Pass 先将角色头部实体写入遮挡深度、将“刘海”网格写入模板值 `1`（关闭颜色写入），再将“眉眼/睫毛”网格以 `StencilCompare = Equal(1)`、忽略与刘海的深度遮挡、\*\*强制正面渲染（背面剔除）\*\*且半透明混合的方式叠加至 `ViewTarget` 。需要特别规避自动合批对 `set_stencil_reference` 的干扰（必要时对参与实体附加 `NoAutomaticBatching` 或按模板引用分桶）。

### 3.3 风格化描边系统：平滑法线、FOV 等宽与动态着色

高质量的二次元外轮廓与结构内描边需要同步攻克**硬边断裂**、**远近粗细失控**与**描边脏灰**三大问题。

在几何外扩方向上，直接沿原始顶点法线外扩会在硬边和 UV 接缝处裂开，而直接用平滑法线覆写原始切线会破坏法线贴图与各向异性高光 。同时，由于角色携带骨骼蒙皮（`SkinnedMesh`）与面部 Morph Targets，若将模型空间平滑法线直接存入顶点色或额外 UV，骨骼动画不会自动对其执行矩阵变换，导致动作期间描边错位 。因此，标准解决方案是**离线将平均后的平滑法线变换到切线空间（Tangent Space）**，压缩为两通道（例如仅存 XY 并利用单位向量性质重建 Z，或采用八面体编码）存入 `TexCoord1`（社区逆向显示《绝区零》采用了 `TexCoord1` 两通道存储）或自定义 glTF 顶点属性 `_SMOOTH_NORMAL` 。在顶点着色器中，先调用 Bevy 内置的 `skinning.wesl` 模块对原始 `Normal` 与 `Tangent` 执行蒙皮变换并构建世界空间 TBN 矩阵，再将解包后的切线空间平滑法线变换至世界或视空间执行外扩 。

在粗细控制上，为避免透视投影下拉近镜头描边糊成黑块、拉远镜头描边消失，插件结合相机垂直 FOV（由投影矩阵元素 \$P\_{11}\$ 反推）、视空间深度钳位以及顶点色权重（《原神》逆向方案使用顶点色 Alpha，《绝区零》使用顶点色 R 通道，用于在鼻尖、眼睑等部位收窄或消隐描边）计算等宽外扩量 ：

$$\text{fov} = 2 \cdot \arctan\!\left(\frac{1}{P_{11}}\right) \cdot \frac{180}{\pi}$$

$$\text{ExpandAmount} = \text{vColorMask} \times \text{OutlineWidth} \times \text{clamp}(|z_{\text{view}}|,\ z_{\min},\ z_{\max}) \times \text{fov} \times k$$

同时在裁剪空间施加微小的 Z 深度偏置，避免凹陷部位描边穿透前景表面。

在 Bevy 生态选型上，虽然社区的 `bevy_mod_outline` 已适配 Bevy 0.20 生态并支持骨骼蒙皮、Morph Targets 与自动生成平滑法线，但其架构面向的是“无内部裁切的外轮廓高亮”（在主 Pass 后借助独立深度缓冲叠加纯色外框）。而《原神》与《绝区零》需要的是**包含衣褶、发丝间隙等内部结构线的传统正面剔除（Front-Face Culling）描边**，且片元阶段必须读取主材质的 `BaseColor` 与 `LightMap.a`/`Metallic`，执行《原神》的 5 分区固定色查表或《绝区零》的动态 HSV 压暗公式（`a = (hsv.y - hsv.z) * 0.2 + 0.6`、`b = smoothstep(0.28, 0.38, NoL) * 0.5 + 0.5`、`hsv.z *= a * b`）。因此，正确路线是**借鉴** **`bevy_mod_outline`** **复用 Bevy** **`MeshPipeline`** **蒙皮/Morph 布局的架构经验，但自研专用的** **`AnimeOutlinePhase`****（正面剔除、共享主 Pass 深度缓冲、直接复用主材质绑定组）**。

下方技术示意图总结了上述面部 SDF 水平映射、切线空间平滑法线外扩以及刘海深度偏移/眉眼透发这三大几何与深度机制的底层原理。

### 3.4 屏幕空间深度边缘光与角色专属阴影

传统菲涅尔（Fresnel）边缘光在角色大曲率平坦表面容易造成“塑料感泛白”，因此《原神》风格普遍采用基于深度缓冲偏移的等宽锐利边缘光 。在 Bevy 0.20 中，为 `Camera3d` 挂载 `DepthPrepass` 与 `NormalPrepass` 后，主着色器即可通过 `bevy_pbr::prepass::utils` 中的 `prepass_depth()` 读取当前帧深度缓冲 。片元着色时将视空间法线投影至屏幕空间，沿该方向偏移固定像素距离（按视空间深度缩放以维持视觉等宽），计算偏移处线性深度与当前深度的差值，超过阈值即输出锐利轮廓光，再结合光照方向遮罩与轻度菲涅尔做背光修饰 。

在阴影系统方面，单纯依赖 Bevy 默认的 `CascadeShadowConfig`（级联阴影图）在角色近景特写时容易出现锯齿或面部脏自阴影 。完整插件应提供三层互补阴影策略：首先，在面部材质中开启**自阴影屏蔽（Self-Shadow Rejection）**，通过阴影采样偏移或屏蔽角色自身投射来避免破坏干净的面部 SDF 与刘海影，同时保留接收大场景建筑或树荫阴影的能力 ；其次，参考商业二次元游戏“3 级 CSM + 1 级角色特写阴影 / POSM（Per-Object Shadow Map）”的实践 ，提供可选的 `CharacterCloseupShadowPlugin`，利用 Bevy 的纯深度相机（仅挂载 `DepthPrepass` 的正交相机）紧贴主角包围盒渲染 1024×1024 局部高精阴影图，并与外围 CSM 平滑衔接，同时设置阴影最低阈值防止双重阴影叠加发黑 ；最后，直接启用 Bevy 0.19+ 原生引入的 **`ContactShadows`**（光源开启 `contact_shadows_enabled`、相机挂载 `ContactShadows`），以极低开销补足发丝根部、衣领缝隙与脚底接地面的微细接触阴影 。

### 3.5 色彩管理与后处理：规避 ACES 偏色与发灰

主流 PBR 引擎默认的 ACES Filmic 色调映射会对高亮度区域施加显著的去饱和与色相偏移，导致高饱和二次元贴图原色与 Ramp 暗部色阶严重发灰失真 。插件提供两级色彩管理配置：

轻量通用模式可将 `Camera3d` 显式配置为 `Tonemapping::Linear`（务必留意 Bevy 0.20 的破坏性改动：`Tonemapping::None` 已变为完全透传并跳过色彩微调、去色带抖动与钳位，若仅想关闭电影感曲线而保留分级与抖动，应使用 `Tonemapping::Linear`），或在后处理中引入中性色调映射曲线（例如在约 0.76–0.80 线性亮度以下保持恒等映射、不施加 S 型对比度扭曲的 Khronos PBR Neutral 思路）。

高阶《绝区零》模式则基于 Bevy 的 `FullscreenMaterial` 与 `FullscreenMaterialPlugin`，在 `Core3dSystems::PostProcess` 阶段且在内置 Tonemapping 之前执行全屏后处理 。着色器按照《绝区零》逆向解析的 LogC 转换函数将 HDR 线性颜色映射至 `[0, 1]` 区间 ：

$$\text{LogC}(x) = \text{clamp}\!\left(0.386036 + 0.0734998 \cdot \log_2(5.5555558 \cdot x + 0.047996),\ 0,\ 1\right)$$

随后以 LogC 坐标采样 3D LUT 纹理完成风格化色阶分级与高光柔化压缩，再配合 `Tonemapping::Linear` 与风格化阈值 Bloom 输出最终画面 。

---

## 四、美术资产与工具链集成方案

要让这套 Bevy 插件真正具备生产可用性，必须解决从 DCC（Blender / Substance Painter）到 Bevy 运行时的自动化数据流转问题，避免开发者在 Rust 代码中为每个模型手工硬编码几十个材质与骨骼参数。

第一，**通过** **`bevy_skein`** **打通 Blender 到 Bevy 的组件与材质桥接**。依托 Bevy 0.18+ 引入的 `GltfExtensionHandler` 机制，`bevy_skein`（0.5+ 版本）及其 Blender 扩展允许美术直接在 Blender 物体、网格与材质面板中挂载 Bevy 反射注册（`#[derive(Reflect)]`）的组件和预设，导出 `.gltf`/`.glb` 后在 Bevy 中加载场景时自动完成实例化 。插件应将 `AnimeMaterialPreset`、`AnimeOutlineSettings`、`AnimeHeadBoneTag`、`AnimeHairPart` 等全部实现 `Reflect` 与 `Default`，使美术在 Blender 中即可完成材质分区与骨骼绑定；配置驱动器与向量参数时需留意 Blender 与 Bevy 之间的坐标轴映射差异 。

第二，**建立标准化的切线空间平滑法线与自定义切线导入流程**。导出 glTF 前，配套提供 Blender Python 烘焙脚本（思路类似业界成熟的 `BakeNormalForLiltoonOutline`），将平滑法线烘焙至切线空间并写入自定义顶点属性或第二套 UV 。脚本在执行前必须自动校验并强制三角化网格（保证与引擎三角化拓扑一致以消除接缝）且拦截 N-gon 多边形面（N-gon 无法正确计算切线空间）。在 Bevy 侧，通过 `GltfPlugin::default().add_custom_vertex_attribute(...)` 注册读取该属性，并保留资产原有的自定义切线而非无条件重算 。

第三，**提供 16 位面部 SDF 阈值图生成流水线**。美术按头部 UV 手绘 0°–180° 间隔的 9 张（或更多）单侧光照阴影遮罩后，通过开源算法或配套 Rust/Python CLI 工具（如 `sdf_shadow_threshold_map`）对相邻角度计算有向距离场（SDF）并插值合成为 **16 位精度** 的单通道阈值图（可选配双边滤波），从根源消除 8 位灰度图在光影移动时的阶梯跳变 。

第四，**防范 Bevy 0.20** **`AssetProcessor`** **破坏风格化核心贴图**。Bevy 0.20 增强了资产处理器，会自动为纹理生成完整 Mipmap 链并应用纹理压缩 。但对于二次元渲染而言，Ramp LUT 与面部 SDF 贴图一旦开启 Mipmap 或有损压缩，远距离下会产生严重的色行串扰、黑边与阴影轮廓破碎 。因此插件必须随库分发标准 `.meta` 配置模板并在加载时执行自动诊断校验：强制 Ramp 与 SDF 关闭 sRGB、禁用 Mipmap、采用 Clamp 寻址并保持无压缩；同时确保 `LightMap`、`Mix0`、`Mix1` 与 `NormalMap` 全部关闭 sRGB 。

第五，**内建实时 Look-Dev 调试面板**。在 `dev` Feature 下，利用 Bevy 0.19–0.20 持续演进的 `bevy_feathers` 编辑器控件或社区成熟的 `bevy-inspector-egui`，提供开箱即用的实时调参面板 ，支持旋转虚拟太阳光、拖动昼夜 Ramp 插值、单通道隔离调试（单独检视 `LightMap.g`、`Mix0.b`、平滑法线、深度边缘光与面部 SDF）以及 `.wesl` 着色器热重载 。

---

## 五、核心风险、工程难点与规避策略

构建此类插件真正的工程瓶颈通常不在着色器数学公式，而在于 **Bevy 渲染底层的硬性约束、跨平台 GPU 硬件上限、引擎高速迭代带来的维护压力，以及对美术资产规范的强依赖**。下表系统梳理了 9 项核心风险及其缓解策略：

| **风险类别** | **具体风险 / 难点** | **底层根因（基于 Bevy 0.20 现状）** | **严重度** | **推荐工程规避与缓解策略** |
| --- | --- | --- | --- | --- |
| **引擎底层限制** | **主 3D 管线无原生 Stencil Buffer** | `CORE_3D_DEPTH_FORMAT` 硬编码为 `Depth32Float`（官方 Issue #21358 尚未默认合入）；`set_stencil_reference` 与自动合批存在冲突，且桌面端与 Android 支持的 Depth-Stencil 格式不统一 | **极高** | 避免直接 Fork 引擎。为“眉眼透发”实现独立的自定义渲染阶段与专用 Depth-Stencil 纹理，运行时动态查询设备能力（桌面优先 `Depth32FloatStencil8`，移动回退 `Depth24PlusStencil8`），并对该阶段实体关闭自动合批或按模板引用分桶 |
| **引擎底层限制** | **MSAA 与 Prepass 深度采样的跨平台冲突** | 深度边缘光与屏幕空间发影依赖 `DepthPrepass`；但在 Bevy 中，带 MSAA 读取 Prepass 纹理需要 `MULTISAMPLED_SHADING` 能力，且在 WebGPU 后端存在已知故障（Issue #19148 需强制 `Msaa::Off`） | **高** | 默认相机预设强制推荐 `Msaa::Off`，改用后处理抗锯齿解决描边与高光锯齿；仅在明确支持多重采样着色的桌面端提供可选 MSAA 分支 |
| **渲染管线与 GPU** | **自定义多 Pass 兼容蒙皮与 Morph 极易崩溃** | 描边、眉眼透发与 POSM 均属于自定义渲染阶段；若手写顶点布局，极易因缺少 `SkinUniforms`、反向绑定矩阵尚未就绪或 Morph Storage Buffer 绑定错位触发 wgpu 验证错误或 Panic | **高** | 切勿从零构建网格顶点管线。所有自定义网格阶段必须直接复用 `MeshPipeline` 的 `MeshLayouts`、`setup_morph_and_skinning_defs` 以及 Bevy 内置蒙皮着色器模块（如 `skinning.wesl`），参照 `bevy_mod_outline` 适配模式实现 |
| **渲染管线与 GPU** | **突破** **`wgpu`** **纹理槽位上限与 GPU-Driven 回退** | `wgpu` 单阶段默认最多 16 张采样纹理，Bevy 视图绑定已占大半；自定义着色器默认回退 CPU 驱动渲染，且 Metal Bindless 限额偏低、部分 Android 驱动会被拉黑回退 | **中高** | 将自定义材质纹理严格压缩在 5–6 张以内（善用 `Texture2DArray` 打包 MatCap 并共享采样器）；在 `AsBindGroup` 启用 `#[bindless]` 接入 GPU 驱动批处理，同时务必在非 Bindless 路径下做回归验证 |
| **引擎迭代与维护** | **Bevy 版本间高频破坏性重构** | 2026 年 1 月至 10 月仅约 9 个月内（0.18 → 0.20），引擎连续经历了 Render-Graph-as-Systems 重写、Resources-as-Components、WESL 替换 `naga_oil`、`Core3d` 弱排序及 `Tonemapping::None` 语义变更 | **高** | 将与 Bevy 渲染内部强耦合的胶水代码（`Core3d` 系统注册、Pipeline 特化、BindGroup 生成）隔离在独立后端模块中，保持上层组件接口与核心 WESL 着色数学函数稳定；明确锁定支持的 Bevy 次版本号 |
| **美术与资产耦合** | **脱离规范资产无法发挥 Shader 表现力** | 缺少平滑法线会导致描边断裂；缺少规范 UV 的面部 SDF 会导致阴影畸变；Bevy 0.20 `AssetProcessor` 默认压缩与 Mipmap 会毁坏 Ramp 与 SDF 精度 | **极高** | 插件必须附带开箱即用的基准测试资产（至少 1 套合规开源模型、通用面部 SDF、默认 10 行 Ramp、`.meta` 模板及 Blender 烘焙脚本），并在运行时对错误色彩空间/压缩配置输出明确诊断警告 |
| **技术信息不对称** | **《绝区零》原厂局部细节存在逆向盲区** | 《绝区零》公测端具备反截帧保护 ，公开社区对其面部 SDF、鼻线动态显隐与完整边缘光公式尚未完全还原 | **中** | 在产品定位上聚焦“风格还原与工业级美术可控性”而非“像素级原厂复刻”。对缺乏公开公式的局部特性，采用经过验证的行业成熟替代方案并开放可调参数 |
| **视觉穿帮与边缘情况** | **透明排序、双阴影发黑与远景描边糊团** | `DepthPrepass` 忽略 Alpha Blend 材质导致半透明物体无法产生深度边缘光与发影 ；POSM 与环境阴影叠加易发黑；多角色交叠时描边深度易冲突 | **中** | 前发刘海坚持“不透明主体 + 独立眉眼透发 Pass”而非整块头发走 Alpha Blend；为 POSM 边缘引入距离渐隐与阴影最低阈值 ；利用视空间深度钳位与深度偏置防止远景描边过粗 |
| **性能开销** | **多 Pass 导致的 Overdraw 与移动端带宽压力** | 全套开启 Prepass、POSM、主 Pass、背面描边、头发 Mask、独立眉眼 Pass 与 LogC 后处理，单个角色每帧将经历 4–6 次蒙皮与几何提交 | **中** | 参考商业二次元 Shader 的性能预算分层做法 ，内建 **PC High / Mobile Medium / Web Low** 画质预设：中低配一键关闭 POSM、屏幕发影与独立模板 Pass（平滑降级为轻量代理阴影或关闭透发） |

上述风险中最容易导致项目在中途失焦的，是“先写完所有 Shader 再寻找模型验证”的逆向顺序。因为二次元 NPR 高度依赖顶点色权重、切线空间平滑法线、特定 UV 布局的 SDF 以及非对称 Ramp LUT，前期若缺乏一套数据完全达标的基准参考角色（Golden Reference Asset），开发者极难判断画面瑕疵究竟源于 WESL 公式错误、色彩空间误设，还是资产拓扑与通道本身的问题。

---

## 六、分阶段实施路线图（从 MVP 到生产级插件）

为有效隔离底层风险并尽早拿到可验证的视觉反馈，建议将插件研发按依赖关系划分为四个递进里程碑，每个里程碑均以可运行的 Bevy 0.20 示例工程作为验收标准：

1. **里程碑一：资产基准与双预设主材质 MVP** 准备 1 套合规开源测试角色模型（含骨骼、面部 UV、预烘焙切线空间平滑法线、LightMap/Mix 贴图、通用 SDF 与 10 行 Ramp）；基于 Bevy 0.20 与 WESL 搭建独立 `AnimeCharacterMaterial`（先跑通标准非 Bindless 路径），完成 `GenshinClassic` 与 `ZzzHybridPbr` 双预设切换 ；实现 `HeadDirectionTracker` 头部骨骼同步与水平投影面部 SDF 阴影，配置 `Tonemapping::Linear` 与贴图线性/无 Mipmap 加载校验 。
2. **里程碑二：背面外扩描边与屏幕空间深度边缘光** 接入 `GltfPlugin::add_custom_vertex_attribute` 读取切线空间平滑法线 ；复用 Bevy `MeshPipeline` 蒙皮/Morph 布局编写 `Core3d` 自定义 `AnimeOutlinePhase`（正面剔除、FOV/深度等宽补偿、支持《原神》5 分区查表与《绝区零》动态 HSV 着色）；在相机挂载 `DepthPrepass`、`NormalPrepass` 与 `Msaa::Off`，在主材质中实现屏幕空间深度偏移边缘光 。
3. **里程碑三：面部进阶表现与角色专属阴影** 实现维护独立 Depth-Stencil 目标的 `EyebrowOverlayPass`（自动探测 `Depth32FloatStencil8` / `Depth24PlusStencil8` 并限定仅正面生效穿透刘海）；实现屏幕空间刘海深度投影 Pass（轻量头发 Mask + 深度偏移采样）及可选的代理网格发影 ；集成 Bevy 0.19+ 原生 `ContactShadows` ，并补齐角色特写 POSM 正交深度相机与面部自阴影屏蔽机制 。
4. **里程碑四：色彩分级、性能优化与工具链收口** 基于 `FullscreenMaterialPlugin` 实现《绝区零》风格的 LogC 空间 3D LUT 后处理 ；为 `AsBindGroup` 启用 `#[bindless]` 打通 GPU 驱动批处理，并完成 WebGPU、Metal 与移动端画质分级开关及回退测试 ；完善 `Reflect` 注册与 `bevy_skein` Blender 集成文档，打包发布 Blender 平滑法线烘焙脚本、16 位面部 SDF 生成工具与实时 Look-Dev 调试面板 。

遵循这一演进路径，可以在最初阶段即跑通具备准确二次元二分明暗与面部光影的可动角色，在中期确立完整的描边与边缘光框架，再将最耗费调试精力的独立模板通道、POSM 与跨平台资产工具链稳妥隔离在后半程，从而最大化降低 Bevy 渲染底层开发的试错成本。