//! An area's `.env` environment: the sun, the sky's cubemaps, the clouds, the fog and wind, the exposure, the camera's turn, the colour table the picture is graded through and the colour of open water, with the game client's defaults for what a file leaves out.

use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct Environment {
    /// The way to the sun in the world's frame, where up is -Z.
    pub sun_toward: [f32; 3],
    /// The sun's colour times its multiplier.
    pub sun: [f32; 3],
    pub shadows: bool,
    pub diffuse_cube: Option<String>,
    pub specular_cube: Option<String>,
    /// How strongly the cubemaps light the scene.
    pub sky: f32,
    /// How much more the cubemaps light a surface per unit of direct light reaching it.
    pub sky_per_light: f32,
    /// The cubemaps' turn about the world, `hor_angle` then `vert_angle`.
    pub cube_angles: [f32; 2],
    pub exposure: f32,
    /// The camera's turn about the world's up axis, `z_rotation` in radians.
    pub camera_turn: f32,
    /// The colour table the finished picture is graded through; without one the client grades nothing.
    pub colour_table: Option<String>,
    /// Open water's colour, with how murky it is as the fourth value.
    pub open_water: [f32; 4],
    pub reflectiveness: f32,
    /// World units to ground texture units.
    pub ground_scale: f32,
    /// How fast the ground texture scrolls across and up, in units a second, and the height it scrolls below.
    pub ground_scroll: [f32; 3],
    pub clouds: Clouds,
    pub fog: Fog,
    /// The object whose material draws the area's screen fog, `player_environment_ao`.
    pub fog_object: Option<String>,
    /// The wind as the shaders' `WindVector`: its way across the ground, 0, and its strength.
    pub wind: [f32; 4],
    /// Music and ambient sound references from the `.env`'s `audio` block.
    pub audio: EnvAudio,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct EnvAudio {
    pub music: Option<String>,
    pub ambient_sound: Option<String>,
    pub ambient_bank: Option<String>,
    pub env_bank: Option<String>,
    pub env_event: Option<String>,
}

/// The screen fog's settings as the client passes them to its shader: `ssf_color` with `ssf_color_alpha`, the layers, each layer's thickness, how fast its texture churns, and how far and how much it thins around the player.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fog {
    pub colour: [f32; 4],
    pub layers: f32,
    pub thickness: f32,
    pub turbulence: f32,
    pub disperse: [f32; 2],
}

impl Fog {
    fn of(block: &Value) -> Self {
        let read = |key: &str, default: f32| number(&block[key]).unwrap_or(default);
        let [r, g, b] = colour(&block["ssf_color"]).unwrap_or([0.5; 3]);
        let disperse = [read("ssf_disperse_radius", 1000.0), read("ssf_feathering", 0.0)];
        Fog { colour: [r, g, b, read("ssf_color_alpha", 0.5)], layers: read("ssf_layer_count", 8.0), thickness: read("ssf_thickness", 30.0), turbulence: read("ssf_turbulence", 40.0), disperse }
    }
}

fn wind(area: &Value) -> [f32; 4] {
    let angle = number(&area["wind_direction_angle"]).unwrap_or(std::f32::consts::PI);
    [angle.cos(), angle.sin(), 0.0, number(&area["wind_intensity"]).unwrap_or(500.0)]
}

/// The clouds whose shadows the sun is cast through.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Clouds {
    pub intensity: f32,
    /// Where the game's SmoothStep centres the shadow on the noise, and how sharply it turns.
    pub midpoint: f32,
    pub sharpness: f32,
    /// Noise texture repeats per world unit.
    pub frequency: f32,
    /// World units a second.
    pub velocity: [f32; 2],
}

/// The texture the client binds as every shader's `noise_sampler`, which the cloud shadows are read from.
pub const NOISE_TEXTURE: &str = "Art/particles/distortion/muddle_double.dds";

impl Clouds {
    fn of(block: &Value) -> Self {
        let read = |key: &str, default: f32| number(&block[key]).unwrap_or(default);
        let (speed, angle) = (read("clouds_speed", 50.0), read("clouds_angle", 0.5));
        Clouds {
            intensity: read("clouds_intensity", 0.9),
            midpoint: read("clouds_midpoint", 0.5),
            sharpness: read("clouds_sharpness", 0.5),
            frequency: 0.001 * read("clouds_scale", 0.5),
            velocity: [angle.cos() * speed, angle.sin() * speed],
        }
    }
}

impl Default for Environment {
    fn default() -> Self {
        Environment {
            sun_toward: toward(DEFAULT_PHI, DEFAULT_THETA),
            sun: [1.0; 3],
            shadows: true,
            diffuse_cube: None,
            specular_cube: None,
            sky: 1.0,
            sky_per_light: 0.0,
            cube_angles: [0.0; 2],
            exposure: 0.99,
            camera_turn: 0.0,
            colour_table: None,
            open_water: [0.1, 0.19, 0.22, 0.01],
            reflectiveness: 0.03,
            ground_scale: 0.004,
            ground_scroll: [0.0; 3],
            clouds: Clouds::of(&Value::Null),
            fog: Fog::of(&Value::Null),
            fog_object: None,
            wind: wind(&Value::Null),
            audio: EnvAudio::default(),
        }
    }
}

// The client's own values for a file that names no sun angle.
const DEFAULT_PHI: f32 = 2.356_194_5;
const DEFAULT_THETA: f32 = 5.497_787_5;

/// `phi` is measured from +Z, which is down, and `theta` turns about it.
fn toward(phi: f32, theta: f32) -> [f32; 3] {
    [phi.sin() * theta.cos(), phi.sin() * theta.sin(), phi.cos()]
}

fn number(v: &Value) -> Option<f32> {
    v.as_f64().map(|n| n as f32)
}

fn colour(v: &Value) -> Option<[f32; 3]> {
    let c = v.as_array()?;
    Some([number(c.first()?)?, number(c.get(1)?)?, number(c.get(2)?)?])
}

fn path(v: &Value) -> Option<String> {
    v.as_str().map(str::trim).filter(|p| !p.is_empty()).map(str::to_string)
}

pub fn parse(text: &str) -> Result<Environment, String> {
    let (_, body) = super::utils::split_json_body(text).ok_or("no JSON document after the header")?;
    let json: Value = serde_json::from_str(body).map_err(|e| e.to_string())?;
    let mut env = Environment::default();
    let light = &json["directional_light"];
    let phi = number(&light["phi"]).unwrap_or(DEFAULT_PHI);
    let theta = number(&light["theta"]).unwrap_or(DEFAULT_THETA);
    env.sun_toward = toward(phi, theta);
    let multiplier = number(&light["multiplier"]).unwrap_or(1.0);
    env.sun = colour(&light["colour"]).unwrap_or([1.0; 3]).map(|c| c * multiplier);
    env.shadows = light["shadows_enabled"].as_bool().unwrap_or(true);
    let mapping = &json["environment_mapping"];
    env.diffuse_cube = path(&mapping["diffuse_cube"]);
    env.specular_cube = path(&mapping["specular_cube"]);
    env.sky = number(&mapping["env_brightness"]).unwrap_or(1.0);
    env.sky_per_light = number(&mapping["direct_light_env_ratio"]).unwrap_or(0.0);
    env.cube_angles = [number(&mapping["hor_angle"]).unwrap_or(0.0), number(&mapping["vert_angle"]).unwrap_or(0.0)];
    let camera = &json["camera"];
    env.exposure = number(&camera["exposure"]).unwrap_or(0.99);
    env.camera_turn = number(&camera["z_rotation"]).unwrap_or(0.0);
    env.colour_table = path(&json["post_transform"]["texture"]);
    let water = &json["water"];
    if let Some(c) = colour(&water["open_water_color"]) {
        env.open_water[..3].copy_from_slice(&c);
    }
    if let Some(m) = number(&water["open_water_murkiness"]) {
        env.open_water[3] = m;
    }
    if let Some(r) = number(&water["reflectiveness"]) {
        env.reflectiveness = r;
    }
    if let Some(scale) = number(&json["area"]["ground_scale"]).filter(|s| *s > 0.0) {
        env.ground_scale = scale;
    }
    env.ground_scroll = ["ground_scroll_speedX", "ground_scroll_speedY", "ground_scroll_height"].map(|key| number(&json["area"][key]).unwrap_or(0.0));
    env.clouds = Clouds::of(&json["clouds"]);
    env.fog = Fog::of(&json["screenspace_fog"]);
    env.fog_object = json["area"]["player_environment_ao"].as_str().filter(|p| !p.is_empty()).map(str::to_string);
    env.wind = wind(&json["area"]);
    let audio = &json["audio"];
    env.audio = EnvAudio {
        music: path(&audio["music"]),
        ambient_sound: path(&audio["ambient_sound"]),
        ambient_bank: path(&audio["ambient_bank"]),
        env_bank: path(&audio["env_bank_name"]),
        env_event: path(&audio["env_event_name"]),
    };
    Ok(env)
}

/// The turn a cubemap is looked up through, as the rows of the matrix a world direction is multiplied by from the left.
pub fn cube_turn(angles: [f32; 2]) -> [[f32; 3]; 3] {
    let (hs, hc) = angles[0].sin_cos();
    let (vs, vc) = angles[1].sin_cos();
    let hor = [[hc, 0.0, hs], [0.0, 1.0, 0.0], [-hs, 0.0, hc]];
    let vert = [[1.0, 0.0, 0.0], [0.0, vc, -vs], [0.0, vs, vc]];
    std::array::from_fn(|r| std::array::from_fn(|c| (0..3).map(|k| vert[r][k] * hor[k][c]).sum()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOWN: &str = r#"version 3
{
  "directional_light": { "colour": [0.08985, 0.1418, 0.28881], "multiplier": 3.0, "phi": 2.19911, "theta": 1.64058 },
  "environment_mapping": { "diffuse_cube": "Art/2DArt/Cubemaps/G1-1v5_diffuse.dds", "specular_cube": "Art/2DArt/Cubemaps/G1-1v5_specular.dds", "env_brightness": 0.34999, "hor_angle": 2.51325, "vert_angle": 1.57079 },
  "water": { "open_water_color": [0.17441, 0.17994, 0.19043] },
  "camera": { "exposure": 1.0 },
  "post_transform": { "texture": "Metadata/EnvironmentSettings/Gallows/4_11_2_showcase.env.post.dds" }
}"#;

    #[test]
    fn the_sun_shines_down_from_its_angles_in_its_colour_times_its_multiplier() {
        let env = parse(TOWN).unwrap();
        assert!(env.sun_toward[2] < -0.5, "the sun is above, toward -Z: {:?}", env.sun_toward);
        assert!((env.sun[2] - 0.86643).abs() < 1e-4);
        assert_eq!(env.diffuse_cube.as_deref(), Some("Art/2DArt/Cubemaps/G1-1v5_diffuse.dds"));
        assert!((env.sky - 0.35).abs() < 1e-3);
        assert_eq!(env.open_water[3], 0.01, "a file without murkiness keeps the client's");
        assert_eq!(env.ground_scale, 0.004);
        assert_eq!(env.camera_turn, 0.0);
        assert_eq!(env.colour_table.as_deref(), Some("Metadata/EnvironmentSettings/Gallows/4_11_2_showcase.env.post.dds"));
    }

    #[test]
    fn a_camera_block_turns_the_camera_and_leaves_the_clients_exposure_when_silent() {
        let env = parse("version 3\n{ \"camera\": { \"far_plane\": 10000.0, \"near_plane\": 400.0, \"z_rotation\": -1.623 } }").unwrap();
        assert_eq!(env.camera_turn, -1.623);
        assert_eq!(env.exposure, 0.99);
    }

    #[test]
    fn a_file_without_a_sun_angle_takes_the_clients() {
        let env = parse("version 3\n{ \"directional_light\": { \"colour\": [1, 1, 1] } }").unwrap();
        assert_eq!(env.sun_toward, toward(DEFAULT_PHI, DEFAULT_THETA));
        assert_eq!(env.sky, 1.0);
        assert_eq!(env.colour_table, None);
        assert_eq!((env.fog, env.fog_object.as_ref()), (Fog { colour: [0.5; 4], layers: 8.0, thickness: 30.0, turbulence: 40.0, disperse: [1000.0, 0.0] }, None), "a file without fog keeps the client's settings");
        assert_eq!(env.wind[3], 500.0);
        assert_eq!(env.clouds, Clouds { intensity: 0.9, midpoint: 0.5, sharpness: 0.5, frequency: 0.0005, velocity: [0.5f32.cos() * 50.0, 0.5f32.sin() * 50.0] }, "a file without clouds keeps the client's");
    }

    #[test]
    #[ignore]
    fn clearfells_clouds_real_data() {
        let (reader, index) = crate::parsers::real_source();
        let files = crate::bundles::extract::FileByFile::new(&index, Some(&reader), None);
        let text = files.read("Metadata/EnvironmentSettings/Gallows/1_town.env").expect("Clearfell's environment is in the index");
        let env = parse(&crate::parsers::utils::decode_text_lossy(&text)).unwrap();
        assert!(env.shadows);
        assert_eq!((env.clouds.intensity, env.clouds.midpoint, env.clouds.sharpness), (1.0, 0.569, 0.675));
        assert!((env.clouds.velocity[0] + 10.0).abs() < 1e-3 && (env.clouds.frequency - 0.000985).abs() < 1e-9, "{:?}", env.clouds);
        assert_eq!(env.fog, Fog { colour: [0.05987, 0.10142, 0.14214, 0.03999], layers: 4.0, thickness: 50.0, turbulence: 10.0, disperse: [1500.0, 0.55] });
        assert_eq!(env.fog_object.as_deref(), Some("Metadata/Terrain/Doodads/Woods/Riverbed/FX/g1_Town_fog.ao"));
        assert!((env.wind[0] + 1.0).abs() < 1e-5 && env.wind[3] == 42.5, "{:?}", env.wind);
    }

    #[test]
    fn clouds_drift_along_their_angle_at_their_speed() {
        let env = parse("version 3\n{ \"clouds\": { \"clouds_scale\": 0.985, \"clouds_intensity\": 1.0, \"clouds_speed\": 10.0, \"clouds_angle\": 3.14159 } }").unwrap();
        assert!((env.clouds.velocity[0] + 10.0).abs() < 1e-4 && env.clouds.velocity[1].abs() < 1e-3, "{:?}", env.clouds.velocity);
        assert_eq!((env.clouds.intensity, env.clouds.midpoint), (1.0, 0.5));
        assert!((env.clouds.frequency - 0.000985).abs() < 1e-9);
    }

    #[test]
    fn the_cube_turn_applies_the_vertical_turn_after_the_horizontal() {
        let m = cube_turn([std::f32::consts::FRAC_PI_2, 0.0]);
        let x = [1.0, 0.0, 0.0];
        let turned: [f32; 3] = std::array::from_fn(|c| (0..3).map(|r| x[r] * m[r][c]).sum());
        assert!((turned[2] - 1.0).abs() < 1e-6, "{:?}", turned);
    }

    #[test]
    fn parses_audio_block_from_env() {
        let doc = r#"version 3
{
  "audio": {
    "env_bank_name": "General_Environment.bank",
    "env_event_name": "/Environment/4.0/Part1/Act1/G1_Town_Clearfell_Encampment.env",
    "music": "A1_Encampment1",
    "ambient_sound": "Audio/Sound Effects/Ambient/4.0/Part1/Act1/G1_Town_Clearfell_Encampment",
    "ambient_bank": "Amb7.bank"
  }
}"#;
        let env = parse(doc).unwrap();
        assert_eq!(env.audio.music.as_deref(), Some("A1_Encampment1"));
        assert_eq!(env.audio.ambient_bank.as_deref(), Some("Amb7.bank"));
        assert_eq!(env.audio.ambient_sound.as_deref(), Some("Audio/Sound Effects/Ambient/4.0/Part1/Act1/G1_Town_Clearfell_Encampment"));
    }
}
