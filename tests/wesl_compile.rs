//! CPU-only WESL compilation and validation gate (FND-06).
//!
//! Compiles the embedded `anime_material.wesl` shader with the `wesl 0.6.0`
//! compiler (resolving `bevy_pbr` / `bevy_render` shader modules from the local
//! Cargo registry unlocked by `Cargo.lock`) and validates the produced WGSL
//! with `naga 30.0.2`. No GPU or window is required, so this test belongs to
//! the default `scripts/check.ps1` CPU gate and is never ignored.

use std::{
    borrow::Cow,
    collections::HashMap,
    env, fs,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use bevy_hoyo_npr::{
    ANIME_EYEBROW_SHADER_PATH, ANIME_HAIR_MASK_SHADER_PATH, ANIME_HAIR_SHADOW_PROXY_SHADER_PATH,
    ANIME_LOGC_LUT_SHADER_PATH, ANIME_OUTLINE_SHADER_PATH, ANIME_OUTLINE_SMOOTH_NORMAL_SHADER_DEF,
    AnimeCharacterMaterial, AnimeMaterialConfig, AnimeMaterialKey, AnimeMaterialKind, AnimePreset,
    PackedMapBRole, SAMPLER_SLOT_COUNT, SHADER_DEF_TABLE, TEXTURE_SLOT_COUNT,
};
use wesl::{
    CompileOptions, Resolver,
    error::ResolveError,
    syntax::{ModulePath, PathOrigin},
};

/// Root module path for the embedded shader (`embedded://bevy_hoyo_npr/shaders/anime_material.wesl`).
const ROOT_MODULE: &str = "bevy_hoyo_npr::shaders::anime_material";

/// Root module path for the embedded outline shader (`embedded://bevy_hoyo_npr/shaders/anime_outline.wesl`).
const OUTLINE_ROOT_MODULE: &str = "bevy_hoyo_npr::shaders::anime_outline";

/// Root module path for the embedded eyebrow overlay shader (`embedded://bevy_hoyo_npr/shaders/eyebrow_overlay.wesl`).
const EYEBROW_ROOT_MODULE: &str = "bevy_hoyo_npr::shaders::eyebrow_overlay";

/// Root module path for the embedded hair mask shader (`embedded://bevy_hoyo_npr/shaders/hair_mask.wesl`).
const HAIR_MASK_ROOT_MODULE: &str = "bevy_hoyo_npr::shaders::hair_mask";

/// Root module path for the embedded proxy hair shadow shader (`embedded://bevy_hoyo_npr/shaders/hair_shadow_proxy.wesl`).
const HAIR_SHADOW_PROXY_ROOT_MODULE: &str = "bevy_hoyo_npr::shaders::hair_shadow_proxy";

/// Root module path for the embedded LogC LUT post-process shader.
const LOGC_LUT_ROOT_MODULE: &str = "bevy_hoyo_npr::shaders::logc_lut";

/// Shared WESL library modules under `src/shaders/common/` (MAT-03).
const COMMON_MODULES: [&str; 4] = [
    "bevy_hoyo_npr::shaders::common::math",
    "bevy_hoyo_npr::shaders::common::lighting",
    "bevy_hoyo_npr::shaders::common::ramp",
    "bevy_hoyo_npr::shaders::common::sdf",
];

/// The six optional boolean shader-defs in addition to preset/prepass bits.
const OPTIONAL_DEFS: [&str; 6] = [
    "HAS_NORMAL_MAP",
    "HAS_MATCAP_ARRAY",
    "FACE_SDF_ENABLED",
    "DEPTH_EDGE_LIGHT_ENABLED",
    "HAIR_SHADOW_ENABLED",
    "MAY_DISCARD",
];

struct ShaderEnvironment {
    resolver: SourceResolver,
    bevy_pbr_dir: PathBuf,
}

struct SourceResolver {
    sources: HashMap<String, String>,
    paths: HashMap<String, PathBuf>,
}

impl SourceResolver {
    fn module_key(path: &ModulePath) -> Option<String> {
        match &path.origin {
            PathOrigin::Package(package) => {
                let canonical = package.rsplit('/').next().unwrap_or(package.as_str());
                if canonical == "constants" {
                    return Some("constants".to_string());
                }
                let mut key = canonical.to_string();
                for component in &path.components {
                    key.push_str("::");
                    key.push_str(component);
                }
                Some(key)
            }
            PathOrigin::Absolute => {
                if path.components.is_empty() {
                    None
                } else {
                    Some(
                        path.components
                            .iter()
                            .map(|c| c.trim_end_matches(".wesl"))
                            .collect::<Vec<_>>()
                            .join("::"),
                    )
                }
            }
            PathOrigin::Relative(_) => None,
        }
    }

    fn canonicalize_package(package: &str) -> String {
        if package.contains('/') {
            package.rsplit('/').next().unwrap_or(package).to_string()
        } else {
            package.to_string()
        }
    }
}

impl Resolver for SourceResolver {
    fn resolve_source<'a>(&'a self, path: &ModulePath) -> Result<Cow<'a, str>, ResolveError> {
        let Some(key) = Self::module_key(path) else {
            return Err(ResolveError::ModuleNotFound(
                path.clone(),
                "relative module paths are not resolved by the test resolver".to_string(),
            ));
        };
        if key == "constants" {
            // Mirrors the `constants` module Bevy generates from the view/mesh
            // shader-def values injected by `MeshPipeline` at runtime.
            return Ok(Cow::Owned(
                "const MATERIAL_BIND_GROUP = 3;\n\
                 const MAX_DIRECTIONAL_LIGHTS = 10;\n\
                 const MAX_CASCADES_PER_LIGHT = 4;\n\
                 const MAX_RECT_LIGHTS = 8;\n"
                    .to_string(),
            ));
        }
        self.sources
            .get(&key)
            .map(|source| Cow::Borrowed(source.as_str()))
            .ok_or_else(|| {
                ResolveError::ModuleNotFound(
                    path.clone(),
                    format!(
                        "module `{key}` was not found in the local Cargo registry shader sources"
                    ),
                )
            })
    }

    fn canonical_path(&self, path: &ModulePath) -> ModulePath {
        match &path.origin {
            PathOrigin::Package(package) if package.contains('/') => ModulePath {
                origin: PathOrigin::Package(Self::canonicalize_package(package)),
                components: path.components.clone(),
            },
            _ => path.clone(),
        }
    }

    fn display_name(&self, path: &ModulePath) -> Option<String> {
        let key = Self::module_key(path)?;
        self.paths.get(&key).map(|path| path.display().to_string())
    }
}

fn cargo_home_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(cargo_home) = env::var_os("CARGO_HOME") {
        candidates.push(PathBuf::from(cargo_home));
    }
    if let Some(user_profile) = env::var_os("USERPROFILE") {
        candidates.push(PathBuf::from(user_profile).join(".cargo"));
    }
    if let Some(home) = env::var_os("HOME") {
        candidates.push(PathBuf::from(home).join(".cargo"));
    }
    candidates
}

fn locked_package_version(package_name: &str) -> Result<String, String> {
    let lock_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.lock");
    let lock = fs::read_to_string(&lock_path)
        .map_err(|err| format!("failed to read {}: {err}", lock_path.display()))?;
    let mut lines = lock.lines();
    while let Some(line) = lines.next() {
        if line.trim() == format!("name = \"{package_name}\"") {
            for next in lines.by_ref() {
                let trimmed = next.trim();
                if let Some(rest) = trimmed.strip_prefix("version = \"")
                    && let Some(version) = rest.strip_suffix('"')
                {
                    return Ok(version.to_string());
                }
                if trimmed.starts_with("[[package]]") {
                    break;
                }
            }
            return Err(format!(
                "package `{package_name}` has no version entry in {}",
                lock_path.display()
            ));
        }
    }
    Err(format!(
        "package `{package_name}` is not present in {}",
        lock_path.display()
    ))
}

fn collect_wesl_files(
    root: &Path,
    dir: &Path,
    module_prefix: &str,
    sources: &mut HashMap<String, String>,
    paths: &mut HashMap<String, PathBuf>,
) -> Result<(), String> {
    let entries =
        fs::read_dir(dir).map_err(|err| format!("failed to list {}: {err}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("failed to read directory entry: {err}"))?;
        let path = entry.path();
        if path.is_dir() {
            let name = entry.file_name().to_string_lossy().to_string();
            let prefix = format!("{module_prefix}::{name}");
            collect_wesl_files(root, &path, &prefix, sources, paths)?;
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("wesl") {
            let stem = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .ok_or_else(|| format!("non-UTF-8 shader file name: {}", path.display()))?;
            let key = format!("{module_prefix}::{stem}");
            let source = fs::read_to_string(&path)
                .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
            sources.insert(key.clone(), source);
            paths.insert(key, path.strip_prefix(root).unwrap_or(&path).to_path_buf());
        }
    }
    Ok(())
}

fn locate_environment() -> Result<ShaderEnvironment, String> {
    let bevy_version = locked_package_version("bevy_pbr")?;
    let candidates = cargo_home_candidates();
    if candidates.is_empty() {
        return Err(format!(
            "CARGO_HOME, USERPROFILE and HOME are all unset; cannot locate the local Cargo registry \
             path <cargo-home>/registry/src/<hash>/bevy_pbr-{bevy_version}"
        ));
    }

    let mut checked = Vec::new();
    for cargo_home in &candidates {
        let registry_src = cargo_home.join("registry").join("src");
        let expected_parent = registry_src
            .join("<hash>")
            .join(format!("bevy_pbr-{bevy_version}"));
        checked.push(expected_parent.display().to_string());
        let Ok(hashes) = fs::read_dir(&registry_src) else {
            continue;
        };
        for hash_entry in hashes.flatten() {
            if !hash_entry.path().is_dir() {
                continue;
            }
            let bevy_pbr_dir = hash_entry.path().join(format!("bevy_pbr-{bevy_version}"));
            if !bevy_pbr_dir.is_dir() {
                continue;
            }

            let mut sources = HashMap::new();
            let mut paths = HashMap::new();

            // Collect all Bevy shader libraries from this registry snapshot so
            // WESL package imports (bevy_pbr, bevy_render, ...) resolve.
            let hash_root = hash_entry.path();
            let packages = fs::read_dir(&hash_root)
                .map_err(|err| format!("failed to list {}: {err}", hash_root.display()))?;
            for pkg_entry in packages.flatten() {
                if !pkg_entry.path().is_dir() {
                    continue;
                }
                let name = pkg_entry.file_name().to_string_lossy().to_string();
                if !name.starts_with("bevy_") {
                    continue;
                }
                let Some((pkg_name, _)) = name.rsplit_once('-') else {
                    continue;
                };
                let src_dir = pkg_entry.path().join("src");
                if !src_dir.is_dir() {
                    continue;
                }
                collect_wesl_files(
                    hash_root.as_path(),
                    &src_dir,
                    pkg_name.replace('-', "_").as_str(),
                    &mut sources,
                    &mut paths,
                )
                .map_err(|err| format!("failed while scanning {name}: {err}"))?;
            }

            // Add this crate's own WESL modules under the bevy_hoyo_npr package.
            // `collect_wesl_files` recurses into `shaders/common/` so imports of
            // `common::{math,lighting,ramp,sdf}` resolve through this resolver.
            let crate_shader_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("src")
                .join("shaders");
            collect_wesl_files(
                &crate_shader_dir,
                &crate_shader_dir,
                "bevy_hoyo_npr::shaders",
                &mut sources,
                &mut paths,
            )
            .map_err(|err| format!("failed while scanning crate shaders: {err}"))?;
            for module in COMMON_MODULES {
                if !sources.contains_key(module) {
                    return Err(format!(
                        "shared WESL module `{module}` was not collected from {}",
                        crate_shader_dir.display()
                    ));
                }
            }

            return Ok(ShaderEnvironment {
                resolver: SourceResolver { sources, paths },
                bevy_pbr_dir,
            });
        }
    }

    Err(format!(
        "could not locate bevy_pbr-{bevy_version} in the local Cargo registry. \
         Checked Cargo home candidates in CARGO_HOME -> USERPROFILE/.cargo -> HOME/.cargo order: {}. \
         Expected paths of the form <cargo-home>/registry/src/<hash>/bevy_pbr-{bevy_version}",
        checked.join(", ")
    ))
}

fn environment() -> Result<&'static ShaderEnvironment, String> {
    static ENV: OnceLock<Result<ShaderEnvironment, String>> = OnceLock::new();
    ENV.get_or_init(locate_environment)
        .as_ref()
        .map_err(Clone::clone)
}

fn compile_and_validate(env: &ShaderEnvironment, shader_defs: &[&str]) -> String {
    compile_module_and_validate(
        env,
        ROOT_MODULE,
        shader_defs,
        "fn fragment",
        CompileOptions {
            imports: true,
            condcomp: true,
            visibility: false,
            ..Default::default()
        },
    )
}

fn compile_module_and_validate(
    env: &ShaderEnvironment,
    module_name: &str,
    shader_defs: &[&str],
    required_wgsl: &str,
    mut options: CompileOptions,
) -> String {
    let module_path: ModulePath = module_name
        .parse()
        .expect("root WESL module path must parse");
    for name in shader_defs {
        options.features.set(*name, true);
    }

    let compiled = wesl::compile(&module_path, &options, &env.resolver).unwrap_or_else(|error| {
        panic!(
            "WESL compilation failed for module `{module_name}` with defs {shader_defs:?}: {}",
            error.diagnostic().render_plain()
        )
    });
    let wgsl = compiled.to_string();
    if !required_wgsl.is_empty() {
        assert!(
            wgsl.contains(required_wgsl),
            "compiled WGSL for `{module_name}` must contain `{required_wgsl}` for defs {shader_defs:?}"
        );
    }

    let module = naga::front::wgsl::parse_str(&wgsl).unwrap_or_else(|error| {
        panic!(
            "naga WGSL parse failed for `{module_name}` with defs {shader_defs:?}: {error:?}\n--- generated WGSL ---\n{wgsl}"
        )
    });
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    );
    if let Err(error) = validator.validate(&module) {
        panic!(
            "naga validation failed for `{module_name}` with defs {shader_defs:?}: {error:?}\n--- generated WGSL ---\n{wgsl}"
        );
    }
    wgsl
}

#[test]
fn anime_material_wesl_compiles_and_validates_full_shader_def_matrix() {
    let env = environment().unwrap_or_else(|err| panic!("{err}"));
    assert!(
        env.bevy_pbr_dir
            .join("src")
            .join("render")
            .join("forward_io.wesl")
            .is_file(),
        "bevy_pbr registry source must contain render/forward_io.wesl"
    );

    let mut compiled_combinations = 0usize;
    for preset_def in ["PRESET_GENSHIN", "PRESET_ZZZ"] {
        for prepass in [false, true] {
            for optional_mask in 0u32..(1 << OPTIONAL_DEFS.len()) {
                let mut defs = vec![preset_def];
                if prepass {
                    defs.push("PREPASS_PIPELINE");
                }
                for (index, name) in OPTIONAL_DEFS.iter().enumerate() {
                    if optional_mask & (1 << index) != 0 {
                        defs.push(name);
                    }
                }
                let _ = compile_and_validate(env, &defs);
                compiled_combinations += 1;
            }
        }
    }
    assert_eq!(compiled_combinations, 256);
    println!("[wesl_compile] validated {compiled_combinations} shader-def combinations");
}

#[test]
fn anime_outline_wesl_compiles_and_validates_preset_skin_morph_matrix() {
    let env = environment().unwrap_or_else(|err| panic!("{err}"));
    assert_eq!(
        ANIME_OUTLINE_SHADER_PATH,
        "embedded://bevy_hoyo_npr/shaders/anime_outline.wesl"
    );
    assert_eq!(ANIME_OUTLINE_SMOOTH_NORMAL_SHADER_DEF, "HAS_SMOOTH_NORMAL");

    let shader_source = include_str!("../src/shaders/anime_outline.wesl");
    assert!(shader_source.contains("PRESET_GENSHIN"));
    assert!(shader_source.contains("PRESET_ZZZ"));
    assert!(shader_source.contains("SKINNED"));
    assert!(shader_source.contains("MORPH_TARGETS"));
    assert!(shader_source.contains("_SMOOTH_NORMAL") || shader_source.contains("smooth_normal"));
    assert!(shader_source.contains("outline_decode_oct"));
    // OUT-04 production outline look: shared material bind group, FOV width,
    // reverse-Z bias, Genshin 5-zone lookup and ZZZ dynamic HSV darkening.
    assert!(shader_source.contains("super::common::math"));
    assert!(shader_source.contains("super::common::ramp::genshin_zone"));
    assert!(shader_source.contains("MATERIAL_BIND_GROUP"));
    assert!(shader_source.contains("swizzle_packed_map_a"));
    assert!(shader_source.contains("clip_from_view[1][1]"));
    assert!(shader_source.contains("clip_position.z"));
    assert!(shader_source.contains("genshin_outline_color"));
    assert!(shader_source.contains("zzz_outline_color"));
    assert!(shader_source.contains("rgb_to_hsv"));
    assert!(shader_source.contains("hsv_to_rgb"));

    // Static MeshPipeline attribute shader-defs (all present on the golden
    // fixture), plus the optional `_SMOOTH_NORMAL` attribute def.
    let base_defs = [
        "MESH_PIPELINE",
        "VERTEX_OUTPUT_INSTANCE_INDEX",
        "VERTEX_POSITIONS",
        "VERTEX_NORMALS",
        "VERTEX_UVS",
        "VERTEX_UVS_A",
        "VERTEX_TANGENTS",
        "VERTEX_COLORS",
        ANIME_OUTLINE_SMOOTH_NORMAL_SHADER_DEF,
    ];

    let skin_morph_variants: [&[&str]; 4] = [
        &[],
        &["SKINNED"],
        &["MORPH_TARGETS"],
        &["SKINNED", "MORPH_TARGETS"],
    ];

    let mut compiled_combinations = 0usize;
    for preset_def in ["PRESET_GENSHIN", "PRESET_ZZZ"] {
        for extra_defs in skin_morph_variants {
            let mut defs = base_defs.to_vec();
            defs.push(preset_def);
            defs.extend_from_slice(extra_defs);
            let _ = compile_module_and_validate(
                env,
                OUTLINE_ROOT_MODULE,
                &defs,
                "fn fragment",
                CompileOptions {
                    imports: true,
                    condcomp: true,
                    visibility: false,
                    ..Default::default()
                },
            );
            let _ = compile_module_and_validate(
                env,
                OUTLINE_ROOT_MODULE,
                &defs,
                "fn vertex",
                CompileOptions {
                    imports: true,
                    condcomp: true,
                    visibility: false,
                    ..Default::default()
                },
            );
            compiled_combinations += 1;
        }
    }
    assert_eq!(compiled_combinations, 8);

    // Fallback paths: missing `_SMOOTH_NORMAL` (NORMAL-only) and missing
    // vertex normals/tangents still compile and validate.
    let mut no_smooth_defs = base_defs
        .iter()
        .copied()
        .filter(|name| *name != ANIME_OUTLINE_SMOOTH_NORMAL_SHADER_DEF)
        .collect::<Vec<_>>();
    no_smooth_defs.push("PRESET_GENSHIN");
    let _ = compile_module_and_validate(
        env,
        OUTLINE_ROOT_MODULE,
        &no_smooth_defs,
        "fn vertex",
        CompileOptions {
            imports: true,
            condcomp: true,
            visibility: false,
            ..Default::default()
        },
    );

    let mut minimal_defs = vec![
        "MESH_PIPELINE",
        "VERTEX_OUTPUT_INSTANCE_INDEX",
        "VERTEX_POSITIONS",
        "PRESET_ZZZ",
    ];
    let _ = compile_module_and_validate(
        env,
        OUTLINE_ROOT_MODULE,
        &minimal_defs,
        "fn vertex",
        CompileOptions {
            imports: true,
            condcomp: true,
            visibility: false,
            ..Default::default()
        },
    );
    minimal_defs.push("VERTEX_NORMALS");
    minimal_defs.push(ANIME_OUTLINE_SMOOTH_NORMAL_SHADER_DEF);
    let _ = compile_module_and_validate(
        env,
        OUTLINE_ROOT_MODULE,
        &minimal_defs,
        "fn vertex",
        CompileOptions {
            imports: true,
            condcomp: true,
            visibility: false,
            ..Default::default()
        },
    );

    // Uniform-buffer skinning/morph path (WebGL/low storage-buffer limit).
    let mut uniform_defs = base_defs.to_vec();
    uniform_defs.extend([
        "PRESET_GENSHIN",
        "SKINNED",
        "MORPH_TARGETS",
        "SKINS_USE_UNIFORM_BUFFERS",
    ]);
    let _ = compile_module_and_validate(
        env,
        OUTLINE_ROOT_MODULE,
        &uniform_defs,
        "fn vertex",
        CompileOptions {
            imports: true,
            condcomp: true,
            visibility: false,
            ..Default::default()
        },
    );

    println!(
        "[wesl_compile] validated anime_outline.wesl preset/skin/morph matrix ({compiled_combinations} combos + fallbacks)"
    );
}

#[test]
fn eyebrow_overlay_wesl_compiles_and_validates_default_combination() {
    let env = environment().unwrap_or_else(|err| panic!("{err}"));
    assert_eq!(
        ANIME_EYEBROW_SHADER_PATH,
        "embedded://bevy_hoyo_npr/shaders/eyebrow_overlay.wesl"
    );

    let shader_source = include_str!("../src/shaders/eyebrow_overlay.wesl");
    assert!(shader_source.contains("fn vertex"));
    assert!(shader_source.contains("fn fragment"));
    assert!(shader_source.contains("EYEBROW_OVERLAY_COLOR"));
    assert!(shader_source.contains("overlay_base_color_texture"));
    assert!(shader_source.contains("overlay_uniform"));
    assert!(
        shader_source.contains("out.uv = vertex_data.uv"),
        "eyebrow_overlay.wesl vertex stage must forward vertex_data.uv to out.uv"
    );

    let base_defs = [
        "MESH_PIPELINE",
        "VERTEX_OUTPUT_INSTANCE_INDEX",
        "VERTEX_POSITIONS",
        "VERTEX_NORMALS",
        "VERTEX_UVS",
        "VERTEX_UVS_A",
        "VERTEX_TANGENTS",
        "VERTEX_COLORS",
    ];
    let no_uv_defs: Vec<&str> = base_defs
        .iter()
        .copied()
        .filter(|name| *name != "VERTEX_UVS_A")
        .collect();
    for defs in [&base_defs[..], &no_uv_defs[..]] {
        let options = CompileOptions {
            imports: true,
            condcomp: true,
            visibility: false,
            ..Default::default()
        };
        let wgsl =
            compile_module_and_validate(env, EYEBROW_ROOT_MODULE, defs, "fn vertex", options);
        assert!(
            wgsl.contains("fn fragment"),
            "compiled eyebrow_overlay.wesl must contain both vertex and fragment entry points"
        );
    }
    println!("[wesl_compile] validated eyebrow_overlay.wesl textured and fallback combinations");
}

#[test]
fn hair_mask_and_shadow_proxy_wesl_compile_and_validate_default_combination() {
    let env = environment().unwrap_or_else(|err| panic!("{err}"));
    assert_eq!(
        ANIME_HAIR_MASK_SHADER_PATH,
        "embedded://bevy_hoyo_npr/shaders/hair_mask.wesl"
    );
    assert_eq!(
        ANIME_HAIR_SHADOW_PROXY_SHADER_PATH,
        "embedded://bevy_hoyo_npr/shaders/hair_shadow_proxy.wesl"
    );

    let hair_mask_source = include_str!("../src/shaders/hair_mask.wesl");
    assert!(hair_mask_source.contains("fn vertex"));
    assert!(hair_mask_source.contains("fn fragment"));

    let proxy_source = include_str!("../src/shaders/hair_shadow_proxy.wesl");
    assert!(proxy_source.contains("fn vertex"));
    assert!(proxy_source.contains("fn fragment"));
    assert!(proxy_source.contains("HAIR_SHADOW_PROXY_COLOR"));

    let base_defs = [
        "MESH_PIPELINE",
        "VERTEX_OUTPUT_INSTANCE_INDEX",
        "VERTEX_POSITIONS",
        "VERTEX_NORMALS",
        "VERTEX_UVS",
        "VERTEX_UVS_A",
        "VERTEX_TANGENTS",
        "VERTEX_COLORS",
    ];
    let options = CompileOptions {
        imports: true,
        condcomp: true,
        visibility: false,
        ..Default::default()
    };
    let mask_wgsl = compile_module_and_validate(
        env,
        HAIR_MASK_ROOT_MODULE,
        &base_defs,
        "fn vertex",
        options.clone(),
    );
    assert!(
        mask_wgsl.contains("fn fragment"),
        "compiled hair_mask.wesl must contain both vertex and fragment entry points"
    );
    let proxy_wgsl = compile_module_and_validate(
        env,
        HAIR_SHADOW_PROXY_ROOT_MODULE,
        &base_defs,
        "fn vertex",
        options.clone(),
    );
    assert!(
        proxy_wgsl.contains("fn fragment"),
        "compiled hair_shadow_proxy.wesl must contain both vertex and fragment entry points"
    );
    println!(
        "[wesl_compile] validated hair_mask.wesl and hair_shadow_proxy.wesl default combinations"
    );
}

#[test]
fn logc_lut_wesl_compiles_and_validates_strip_and_3d_variants() {
    let env = environment().unwrap_or_else(|err| panic!("{err}"));
    assert_eq!(
        ANIME_LOGC_LUT_SHADER_PATH,
        "embedded://bevy_hoyo_npr/shaders/logc_lut.wesl"
    );
    let shader_source = include_str!("../src/shaders/logc_lut.wesl");
    assert!(shader_source.contains("@if(LOG_LUT_3D)"));
    assert!(shader_source.contains("@if(!LOG_LUT_3D)"));
    assert!(shader_source.contains("common::math"));
    assert!(shader_source.contains("linear_to_logc"));
    assert!(shader_source.contains("texture_3d"));
    assert!(shader_source.contains("logc_lut_strip_slice_uv"));
    assert!(shader_source.contains("logc_lut_compress_channel"));

    let options = CompileOptions {
        imports: true,
        condcomp: true,
        visibility: false,
        ..Default::default()
    };
    for defs in [&[][..], &["LOG_LUT_3D"][..]] {
        let wgsl = compile_module_and_validate(
            env,
            LOGC_LUT_ROOT_MODULE,
            defs,
            "fn fragment",
            options.clone(),
        );
        assert!(
            wgsl.contains("fn fragment"),
            "compiled logc_lut.wesl must contain the fragment entry point for defs {defs:?}"
        );
        if defs.contains(&"LOG_LUT_3D") {
            assert!(
                wgsl.contains("texture_3d") || wgsl.contains("texture_3d<f32>"),
                "LOG_LUT_3D variant must bind a 3D LUT texture"
            );
        } else {
            assert!(
                wgsl.contains("logc_lut_strip_slice_uv"),
                "default variant must sample the packed 2D strip"
            );
        }
    }
    println!("[wesl_compile] validated logc_lut.wesl with LOG_LUT_3D off and on");
}

#[test]
fn shared_common_wesl_modules_compile_and_validate_independently() {
    let env = environment().unwrap_or_else(|err| panic!("{err}"));
    for module in COMMON_MODULES {
        let wgsl = compile_module_and_validate(
            env,
            module,
            &[],
            "fn ",
            CompileOptions {
                imports: true,
                condcomp: true,
                visibility: false,
                strip: false,
                keep_main: true,
                ..Default::default()
            },
        );
        assert!(
            wgsl.contains("fn "),
            "common module `{module}` must emit compiled WGSL functions"
        );
    }
    // `anime_material.wesl` imports the common math module and still compiles.
    let material_source = include_str!("../src/shaders/anime_material.wesl");
    assert!(
        material_source.contains("common::math"),
        "anime_material.wesl must import the shared common math module"
    );
}

#[test]
fn anime_material_wesl_compiles_with_bevy_pipeline_defs() {
    let env = environment().unwrap_or_else(|err| panic!("{err}"));
    let main_defs = [
        "PRESET_ZZZ",
        "HAS_NORMAL_MAP",
        "HAS_MATCAP_ARRAY",
        "FACE_SDF_ENABLED",
        "VERTEX_POSITIONS",
        "VERTEX_NORMALS",
        "VERTEX_UVS",
        "VERTEX_UVS_A",
        "VERTEX_OUTPUT_INSTANCE_INDEX",
    ];
    let prepass_defs = [
        "PRESET_ZZZ",
        "PREPASS_PIPELINE",
        "HAS_NORMAL_MAP",
        "HAS_MATCAP_ARRAY",
        "FACE_SDF_ENABLED",
        "VERTEX_POSITIONS",
        "VERTEX_NORMALS",
        "VERTEX_UVS",
        "VERTEX_UVS_A",
        "NORMAL_PREPASS",
        "NORMAL_PREPASS_OR_DEFERRED_PREPASS",
        "DEPTH_PREPASS",
        "VERTEX_OUTPUT_INSTANCE_INDEX",
    ];
    compile_and_validate(env, &main_defs);
    compile_and_validate(env, &prepass_defs);

    // Depth edge light path: main shader specialized with DEPTH_PREPASS +
    // NORMAL_PREPASS + DEPTH_EDGE_LIGHT_ENABLED reads prepass depth/normals.
    let mut edge_main_defs = main_defs.to_vec();
    edge_main_defs.extend([
        "DEPTH_EDGE_LIGHT_ENABLED",
        "DEPTH_PREPASS",
        "NORMAL_PREPASS",
        "NORMAL_PREPASS_OR_DEFERRED_PREPASS",
        "VIEW_PROJECTION_PERSPECTIVE",
    ]);
    compile_and_validate(env, &edge_main_defs);

    // Prepass alpha discard path (MAY_DISCARD) must compile and validate in
    // the shared PREPASS_PIPELINE entry.
    let mut discard_prepass_defs = prepass_defs.to_vec();
    discard_prepass_defs.extend(["MAY_DISCARD", "VERTEX_UVS_A"]);
    compile_and_validate(env, &discard_prepass_defs);

    // Hair shadow branch (FACE-02): HAIR_SHADOW_ENABLED consumes the shared
    // DepthPrepass depth and the view transmission slot (bindings 24/25).
    for preset_def in ["PRESET_GENSHIN", "PRESET_ZZZ"] {
        let mut hair_defs: Vec<&str> = main_defs
            .iter()
            .copied()
            .filter(|def| *def != "PRESET_ZZZ")
            .collect();
        hair_defs.extend([
            preset_def,
            "HAIR_SHADOW_ENABLED",
            "DEPTH_PREPASS",
            "NORMAL_PREPASS",
            "NORMAL_PREPASS_OR_DEFERRED_PREPASS",
            "VIEW_TRANSMISSION_TEXTURE",
            "FACE_SDF_ENABLED",
            "VIEW_PROJECTION_PERSPECTIVE",
        ]);
        let wgsl = compile_and_validate(env, &hair_defs);
        assert!(
            wgsl.contains("anime_hair_shadow_mask"),
            "HAIR_SHADOW_ENABLED branch must compile the hair shadow sampler for {preset_def}"
        );
    }
}

#[test]
fn face_uniform_uses_independent_binding_and_keeps_texture_slots() {
    let material_source = include_str!("../src/material/anime_material.rs");
    assert!(
        material_source.contains("#[data(13, AnimeFaceUniform, binding_array(11))]"),
        "AnimeFaceUniform must bind independently at binding 13 (bindless data array 11)"
    );
    assert!(
        material_source.contains("#[data(0, AnimeMaterialUniform, binding_array(10))]"),
        "AnimeMaterialUniform must keep binding 0 (bindless data array 10)"
    );
    assert!(
        material_source.contains("#[bindless(index_table(range(0..14)))]"),
        "AnimeCharacterMaterial must declare the 14-entry bindless index table"
    );
    let shader_source = include_str!("../src/shaders/anime_material.wesl");
    assert!(shader_source.contains("@if(!BINDLESS) {"));
    assert!(shader_source.contains("@binding(13) var<uniform> face_uniform"));
    assert!(shader_source.contains("@binding(10) var<storage> anime_material_array"));
    assert!(shader_source.contains("@binding(11) var<storage> anime_face_uniform_array"));
    assert!(shader_source.contains("struct AnimeFaceUniform"));
    assert!(shader_source.contains("fn anime_face_sdf_shadow"));
    for helper in [
        "face_sdf_light_xz",
        "face_sdf_sample_coords",
        "face_sdf_light_factor",
        "face_sdf_shadow",
    ] {
        assert!(
            shader_source.contains(helper),
            "anime_material.wesl must wire common::sdf helper `{helper}`"
        );
    }
    assert_eq!(TEXTURE_SLOT_COUNT, 6);
    assert_eq!(SAMPLER_SLOT_COUNT, 6);
}

#[test]
fn bindless_material_and_outline_wesl_compile_and_validate() {
    let env = environment().unwrap_or_else(|err| panic!("{err}"));
    let material_source = include_str!("../src/shaders/anime_material.wesl");
    let outline_source = include_str!("../src/shaders/anime_outline.wesl");
    assert!(material_source.contains("binding_array") || material_source.contains("BINDLESS"));
    assert!(outline_source.contains("BINDLESS"));
    assert!(
        outline_source.contains("mesh[in.instance_index].material_and_lightmap_bind_group_slot")
    );

    let base_vertex_defs = [
        "VERTEX_POSITIONS",
        "VERTEX_NORMALS",
        "VERTEX_UVS",
        "VERTEX_UVS_A",
        "VERTEX_OUTPUT_INSTANCE_INDEX",
    ];
    let optional_defs = [
        "HAS_NORMAL_MAP",
        "HAS_MATCAP_ARRAY",
        "FACE_SDF_ENABLED",
        "DEPTH_EDGE_LIGHT_ENABLED",
        "HAIR_SHADOW_ENABLED",
        "MAY_DISCARD",
    ];

    let mut material_variants = 0usize;
    for preset_def in ["PRESET_GENSHIN", "PRESET_ZZZ"] {
        for prepass in [false, true] {
            for all_optional in [false, true] {
                let mut defs: Vec<&str> = vec!["BINDLESS", preset_def];
                defs.extend(base_vertex_defs);
                if prepass {
                    defs.extend(["PREPASS_PIPELINE", "MAY_DISCARD", "VERTEX_UVS_A"]);
                } else {
                    defs.extend([
                        "DEPTH_PREPASS",
                        "NORMAL_PREPASS",
                        "NORMAL_PREPASS_OR_DEFERRED_PREPASS",
                        "VIEW_PROJECTION_PERSPECTIVE",
                    ]);
                }
                if all_optional {
                    defs.extend(optional_defs);
                }
                let wgsl = compile_module_and_validate(
                    env,
                    ROOT_MODULE,
                    &defs,
                    "fn fragment",
                    CompileOptions {
                        imports: true,
                        condcomp: true,
                        visibility: false,
                        ..Default::default()
                    },
                );
                assert!(
                    wgsl.contains("anime_material_indices"),
                    "bindless material WGSL must declare the index table for {preset_def} prepass={prepass} optional={all_optional}"
                );
                assert!(
                    wgsl.contains("binding_array"),
                    "bindless material WGSL must use binding arrays for {preset_def} prepass={prepass} optional={all_optional}"
                );
                material_variants += 1;
            }
        }
    }
    assert_eq!(material_variants, 8);

    let outline_base_defs = [
        "MESH_PIPELINE",
        "VERTEX_OUTPUT_INSTANCE_INDEX",
        "VERTEX_POSITIONS",
        "VERTEX_NORMALS",
        "VERTEX_UVS",
        "VERTEX_UVS_A",
        "VERTEX_TANGENTS",
        "VERTEX_COLORS",
        ANIME_OUTLINE_SMOOTH_NORMAL_SHADER_DEF,
        "BINDLESS",
    ];
    let mut outline_variants = 0usize;
    for preset_def in ["PRESET_GENSHIN", "PRESET_ZZZ"] {
        for extra_defs in [&[][..], &["SKINNED", "MORPH_TARGETS"][..]] {
            let mut defs = outline_base_defs.to_vec();
            defs.push(preset_def);
            defs.extend_from_slice(extra_defs);
            let options = CompileOptions {
                imports: true,
                condcomp: true,
                visibility: false,
                ..Default::default()
            };
            let vertex_wgsl = compile_module_and_validate(
                env,
                OUTLINE_ROOT_MODULE,
                &defs,
                "fn vertex",
                options.clone(),
            );
            let fragment_wgsl = compile_module_and_validate(
                env,
                OUTLINE_ROOT_MODULE,
                &defs,
                "fn fragment",
                options,
            );
            assert!(
                vertex_wgsl.contains("fn vertex"),
                "bindless outline vertex entry missing for {preset_def}"
            );
            assert!(
                fragment_wgsl.contains("anime_outline_material_indices"),
                "bindless outline fragment must declare the index table for {preset_def}"
            );
            assert!(
                fragment_wgsl.contains("binding_array"),
                "bindless outline fragment must use binding arrays for {preset_def}"
            );
            outline_variants += 1;
        }
    }
    assert_eq!(outline_variants, 4);
    println!(
        "[wesl_compile] validated bindless material ({material_variants} variants) and outline ({outline_variants} variants)"
    );
}

#[test]
fn material_slots_stay_within_the_six_texture_budget() {
    assert_eq!(TEXTURE_SLOT_COUNT, 6);
    assert_eq!(SAMPLER_SLOT_COUNT, 6);

    let source = include_str!("../src/material/anime_material.rs");
    let texture_attrs: Vec<&str> = source
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            trimmed.starts_with("#[texture(").then_some(trimmed)
        })
        .collect();
    let sampler_attrs: Vec<&str> = source
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            trimmed.starts_with("#[sampler(").then_some(trimmed)
        })
        .collect();
    assert_eq!(
        texture_attrs.len(),
        6,
        "material must have exactly 6 texture slots"
    );
    assert_eq!(
        sampler_attrs.len(),
        6,
        "material must have exactly 6 sampler slots"
    );
    assert_eq!(texture_attrs[0], "#[texture(1)]");
    assert_eq!(texture_attrs[5], "#[texture(11, dimension = \"2d_array\")]");
    assert_eq!(sampler_attrs[0], "#[sampler(2)]");
    assert_eq!(sampler_attrs[5], "#[sampler(12)]");
}

#[test]
fn shader_def_table_matches_frozen_adr_bits_and_shader_source() {
    let expected = [
        ("PRESET_GENSHIN", 1u32 << 0),
        ("PRESET_ZZZ", 1u32 << 1),
        ("HAS_NORMAL_MAP", 1u32 << 2),
        ("HAS_MATCAP_ARRAY", 1u32 << 3),
        ("PREPASS_PIPELINE", 1u32 << 4),
        ("FACE_SDF_ENABLED", 1u32 << 5),
        ("DEPTH_EDGE_LIGHT_ENABLED", 1u32 << 6),
        ("HAIR_SHADOW_ENABLED", 1u32 << 7),
        ("MAY_DISCARD", 1u32 << 9),
    ];
    assert_eq!(SHADER_DEF_TABLE.len(), expected.len());
    let shader_source = include_str!("../src/shaders/anime_material.wesl");
    for ((name, key), (expected_name, expected_bit)) in SHADER_DEF_TABLE.iter().zip(expected) {
        assert_eq!(*name, expected_name);
        assert_eq!(key.bits(), expected_bit);
        assert!(
            shader_source.contains(name),
            "shader source must mention shader-def `{name}`"
        );
    }
    let shader_file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("shaders")
        .join("anime_material.wesl");
    assert!(shader_file.is_file());
    assert!(shader_source.contains("bevy_pbr::prepass::io::VertexOutput"));
    assert!(shader_source.contains("bevy_pbr::render::forward_io::VertexOutput"));
    assert!(shader_source.contains("bevy_pbr::prepass::utils"));
    assert!(shader_source.contains("depth_ndc_to_view_z"));
    assert!(shader_source.contains("MAY_DISCARD"));
}

#[test]
fn invalid_material_keys_are_rejected_and_material_key_composition_is_stable() {
    let genshin = AnimeMaterialKey::GENSHIN_CLASSIC.bits();
    let zzz = AnimeMaterialKey::ZZZ_HYBRID_PBR.bits();

    assert!(
        AnimeMaterialKey::from_bits(0).is_none(),
        "empty preset key must be rejected"
    );
    assert!(
        AnimeMaterialKey::from_bits(genshin | zzz).is_none(),
        "both preset bits set must be rejected"
    );
    assert!(
        AnimeMaterialKey::from_bits(genshin | zzz | AnimeMaterialKey::PREPASS_PIPELINE.bits())
            .is_none()
    );
    // Bit 8 is the pipeline-only DOUBLE_SIDED specialization bit; bits >= 9
    // remain reserved and rejected.
    assert!(
        AnimeMaterialKey::from_bits(genshin | (1 << 8))
            .expect("DOUBLE_SIDED key bit is valid")
            .contains(AnimeMaterialKey::DOUBLE_SIDED)
    );
    assert!(
        AnimeMaterialKey::from_bits(genshin | (1 << 9))
            .expect("MAY_DISCARD key bit is valid")
            .contains(AnimeMaterialKey::MAY_DISCARD)
    );
    assert!(AnimeMaterialKey::from_bits(genshin | (1 << 10)).is_none());

    let prepass = AnimeMaterialKey::GENSHIN_CLASSIC.with_prepass();
    assert_eq!(prepass.bits(), genshin | (1 << 4));
    assert_eq!(AnimeMaterialKey::from_bits(prepass.bits()), Some(prepass));

    let config = AnimeMaterialConfig {
        packed_map_b_role: PackedMapBRole::FaceSdf,
        material_kind: AnimeMaterialKind::Face,
        ..Default::default()
    };
    let material = AnimeCharacterMaterial::new(
        AnimePreset::ZzzHybridPbr,
        config.clone(),
        Default::default(),
        Some(Default::default()),
        Some(Default::default()),
        Some(Default::default()),
        Default::default(),
        Some(Default::default()),
    );
    let key = AnimeMaterialKey::from(&material);
    assert_eq!(key, material.key());
    assert!(key.contains(AnimeMaterialKey::ZZZ_HYBRID_PBR));
    assert!(!key.contains(AnimeMaterialKey::GENSHIN_CLASSIC));
    assert!(key.contains(AnimeMaterialKey::HAS_NORMAL_MAP));
    assert!(key.contains(AnimeMaterialKey::HAS_MATCAP_ARRAY));
    assert!(key.contains(AnimeMaterialKey::FACE_SDF_ENABLED));

    let genshin_material = AnimeCharacterMaterial::new(
        AnimePreset::GenshinClassic,
        config,
        Default::default(),
        Some(Default::default()),
        Some(Default::default()),
        Some(Default::default()),
        Default::default(),
        Some(Default::default()),
    );
    let genshin_key = AnimeMaterialKey::from(&genshin_material);
    assert!(genshin_key.contains(AnimeMaterialKey::GENSHIN_CLASSIC));
    assert!(
        !genshin_key.contains(AnimeMaterialKey::HAS_MATCAP_ARRAY),
        "GenshinClassic must never set HAS_MATCAP_ARRAY"
    );
}

#[test]
fn material_shader_skeleton_wires_uniform_fields_and_swizzle_helpers() {
    let source = include_str!("../src/shaders/anime_material.wesl");
    for field in [
        "material_kind",
        "flags",
        "specular_color",
        "matcap_tint",
        "swizzle_packed_map_a",
        "swizzle_packed_map_b",
        "packed_map_b_role",
        "ramp_shadow_range",
        "reserved",
        "alpha_cutoff",
        "alpha_multiplier",
    ] {
        assert!(
            source.contains(field),
            "anime_material.wesl must wire AnimeMaterialUniform field `{field}`"
        );
    }
    for helper in ["swizzle_channel", "apply_channel_swizzle"] {
        assert!(
            source.contains(helper),
            "anime_material.wesl must define swizzle placeholder helper `{helper}`"
        );
    }
    assert!(source.contains("@if(PREPASS_PIPELINE)"));
    assert!(source.contains("@if(PRESET_GENSHIN)"));
    assert!(source.contains("@if(PRESET_ZZZ)"));
}
