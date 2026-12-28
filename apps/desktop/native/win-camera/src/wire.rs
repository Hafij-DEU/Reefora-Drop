//! What the camera and the app's helper agree on (native/win-helper/src/camera.rs uses this file too).
//! The camera asks for a picture with one byte and gets WIDTH x HEIGHT in YUY2.

/// The camera's class, which the installer registers (build/installer.nsh).
pub const CLSID: u128 = 0x7c1f6e0a_52d4_4b39_9e58_3f0b6ad2c871;
pub const PIPE: &str = r"\\.\pipe\reefora-drop-camera";
pub const WIDTH: usize = 1280;
pub const HEIGHT: usize = 720;
pub const FRAME: usize = WIDTH * HEIGHT * 2;

pub fn black() -> Vec<u8> {
    [16u8, 128].repeat(WIDTH * HEIGHT)
}
