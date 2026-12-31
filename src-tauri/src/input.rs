use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use windows_sys::Win32::UI::{
    Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
        KEYEVENTF_KEYUP, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
        MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
        MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT,
    },
    WindowsAndMessaging::{
        GetSystemMetrics, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN,
        SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    },
};
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum InputMessage {
    Relative { dx: i16, dy: i16 },
    Move { x: f64, y: f64 },
    Button { button: u8, down: bool },
    Wheel { delta: i32 },
    Key { vk: u16, down: bool },
}

// The primary display starts at (0,0), even if another display is to its left.
fn primary_axis(fraction: f64, origin: f64, size: f64, captured: f64) -> i32 {
    let pixel = (fraction.clamp(0., 1.) * captured)
        .floor()
        .min(captured - 1.)
        - origin;
    ((pixel + 0.5) * 65536. / size).floor().clamp(0., 65535.) as i32
}

fn virtual_coordinate(
    fraction: f64,
    origin_metric: i32,
    size_metric: i32,
    captured_metric: i32,
) -> i32 {
    unsafe {
        let origin = GetSystemMetrics(origin_metric) as f64;
        let size = GetSystemMetrics(size_metric).max(1) as f64;
        let captured = GetSystemMetrics(captured_metric).max(1) as f64;
        primary_axis(fraction, origin, size, captured)
    }
}
#[derive(Default)]
pub struct Injector {
    keys: HashSet<u16>,
    buttons: HashSet<u8>,
}

fn send(input: INPUT) -> Result<(), String> {
    let sent = unsafe { SendInput(1, &input, std::mem::size_of::<INPUT>() as i32) };
    if sent == 1 {
        Ok(())
    } else {
        Err("Windows 拒绝输入注入，可能目标窗口权限更高或桌面已锁定".into())
    }
}

fn mouse(dx: i32, dy: i32, data: u32, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn extended(vk: u16) -> bool {
    matches!(vk, 0x21..=0x28 | 0x2D..=0x2E | 0x5B..=0x5C | 0xA3 | 0xA5)
}

impl Injector {
    pub fn apply(&mut self, message: InputMessage) -> Result<(), String> {
        match message {
            InputMessage::Relative { dx, dy } => {
                send(mouse(dx.into(), dy.into(), 0, MOUSEEVENTF_MOVE))
            }
            InputMessage::Move { x, y } => {
                if !x.is_finite() || !y.is_finite() {
                    return Err("鼠标坐标无效".into());
                }
                let dx = virtual_coordinate(x, SM_XVIRTUALSCREEN, SM_CXVIRTUALSCREEN, SM_CXSCREEN);
                let dy = virtual_coordinate(y, SM_YVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_CYSCREEN);
                send(mouse(
                    dx,
                    dy,
                    0,
                    MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                ))
            }
            InputMessage::Button { button, down } => {
                let flags = match (button, down) {
                    (0, true) => MOUSEEVENTF_LEFTDOWN,
                    (0, false) => MOUSEEVENTF_LEFTUP,
                    (1, true) => MOUSEEVENTF_MIDDLEDOWN,
                    (1, false) => MOUSEEVENTF_MIDDLEUP,
                    (2, true) => MOUSEEVENTF_RIGHTDOWN,
                    (2, false) => MOUSEEVENTF_RIGHTUP,
                    _ => return Err("鼠标按钮无效".into()),
                };
                send(mouse(0, 0, 0, flags))?;
                if down {
                    self.buttons.insert(button);
                } else {
                    self.buttons.remove(&button);
                }
                Ok(())
            }
            InputMessage::Wheel { delta } => {
                let delta = delta.clamp(-1200, 1200);
                send(mouse(0, 0, (delta as i32) as u32, MOUSEEVENTF_WHEEL))
            }
            InputMessage::Key { vk, down } => {
                if vk == 0 || vk > 0xFE {
                    return Err("键码无效".into());
                }
                let mut flags = 0;
                if !down {
                    flags |= KEYEVENTF_KEYUP;
                }
                if extended(vk) {
                    flags |= KEYEVENTF_EXTENDEDKEY;
                }
                let input = INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: vk,
                            wScan: 0,
                            dwFlags: flags,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                };
                send(input)?;
                if down {
                    self.keys.insert(vk);
                } else {
                    self.keys.remove(&vk);
                }
                Ok(())
            }
        }
    }

    pub fn release_all(&mut self) {
        let buttons: Vec<u8> = self.buttons.drain().collect();
        for button in buttons {
            let _ = self.apply(InputMessage::Button {
                button,
                down: false,
            });
        }
        let keys: Vec<u16> = self.keys.drain().collect();
        for vk in keys {
            let _ = self.apply(InputMessage::Key { vk, down: false });
        }
    }
}

impl Drop for Injector {
    fn drop(&mut self) {
        self.release_all();
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_screen_stays_inside_virtual_desktop() {
        for (origin, size) in [(0, 1920), (-1920, 3840), (0, 3840), (-1080, 3000)] {
            for (fraction, expected) in [(-1., 0), (0., 0), (0.5, 960), (1., 1919), (2., 1919)] {
                let value = primary_axis(fraction, origin as f64, size as f64, 1920.);
                assert_eq!(value * size / 65536 + origin, expected);
            }
        }
    }

    #[test]
    #[ignore]
    fn windows_accepts_neutral_wheel_event() {
        let mut injector = Injector::default();
        injector.apply(InputMessage::Wheel { delta: 0 }).unwrap();
    }
}
