//! La asignación de cada mando genérico: por cada sitio, qué botón o eje del
//! aparato lo ocupa, contados en el orden en que HID los declara. Datos de
//! SDL_GameControllerDB (licencia zlib), solo USB; 255 es que no lo tiene.
//! Sitios: sur, este, oeste, norte, L1, R1, L2, R2, selección, inicio, guía,
//! L3, R3, cruz arriba, abajo, izquierda y derecha; ejes X, Y, RX, RY y los
//! dos gatillos.

pub const N: u8 = 255;

/// (fabricante, producto, botones, ejes).
pub type Asignacion = (u16, u16, [u8; 17], [u8; 6]);

#[rustfmt::skip]
pub const TABLA: [Asignacion; 200] = [
    (0x0079, 0x0006, [2, 1, 3, 0, 4, 5, 6, 7, 8, 9, N, 10, 11, N, N, N, N], [0, 1, 3, 4, N, N]), // USB Gamepad
    (0x0079, 0x0016, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, N, N, N, N, N, N, N], [0, 1, N, N, N, N]), // Retro Fighters D6
    (0x0079, 0x0122, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, N, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // ZhiXu GuliKit D
    (0x0079, 0x1800, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, N, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Mayflash Wii U Pro Adapter
    (0x0079, 0x1803, [2, 3, 0, 1, 4, 5, 6, 7, 8, 9, 11, N, N, N, N, N, N], [0, 1, 2, 3, N, N]), // Mayflash Wii DolphinBar
    (0x0079, 0x181a, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Venom PS4 Arcade Joystick
    (0x0079, 0x181b, [1, 2, 0, 3, 4, 5, N, N, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 5, 3, 4]), // Venom PS4 Arcade Joystick
    (0x0079, 0x181c, [0, 1, 3, 4, 6, 7, 8, 9, 10, 11, 15, 13, 14, N, N, N, N], [0, 1, 2, 3, N, N]), // TGZ Controller
    (0x0079, 0x1830, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, N, N, N, N, N, N], [0, 1, N, N, N, N]), // Arcade Fightstick F300
    (0x0079, 0x1843, [1, 0, 2, 3, N, 7, N, N, N, 9, N, N, N, N, N, N, N], [0, 1, 5, 2, 3, 4]), // Mayflash GameCube Adapter
    (0x0079, 0x1844, [1, 0, 2, 3, N, 7, N, N, N, 9, N, N, N, 12, 14, 15, 13], [0, 1, 5, 2, 3, 4]), // Mayflash GameCube Controller
    (0x0079, 0x1845, [1, 0, 2, 3, N, 7, N, N, N, 9, N, N, N, N, N, N, N], [0, 1, 5, 2, 3, 4]), // NEXiLUX GameCube Adapter
    (0x0079, 0x1846, [1, 0, 2, 3, N, 7, 4, 5, N, 9, N, N, N, 12, 14, 15, 13], [0, 1, N, N, N, N]), // Nintendo GameCube Adapter
    (0x0079, 0x18d2, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Mayflash Magic NS
    (0x0079, 0x18d4, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // GPD Win 2 Controller
    (0x044f, 0xb300, [0, 2, 1, 3, 4, 6, 5, 7, 9, 10, 8, 11, 12, N, N, N, N], [0, 1, 2, 3, N, N]), // Thrustmaster Firestorm Dual Power
    (0x044f, 0xb303, [0, 2, 1, 3, 4, 6, 8, 9, N, N, N, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Thrustmaster Firestorm Dual Analog 2
    (0x044f, 0xb304, [0, 2, 1, 3, 4, 6, 5, 7, 8, 9, N, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Thrustmaster Firestorm Dual Power
    (0x044f, 0xb312, [0, 2, 1, 3, 4, 6, 5, 7, 8, 9, N, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Thrustmaster Vibrating Gamepad
    (0x044f, 0xb315, [0, 2, 1, 3, 4, 6, 5, 7, 8, 9, N, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Thrustmaster Dual Analog 4
    (0x044f, 0xb320, [0, 2, 1, 3, 4, 6, 5, 7, 8, 9, N, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Thrustmaster Dual Trigger
    (0x044f, 0xb323, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, N, 10, 11, N, N, N, N], [0, 1, 2, 5, N, N]), // Thrustmaster Dual Trigger PlayStation Controller
    (0x044f, 0xb326, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // Thrustmaster GP XID
    (0x044f, 0xd007, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Thrustmaster T Mini
    (0x044f, 0xd008, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, N, 10, 11, N, N, N, N], [0, 1, 2, 5, N, N]), // Thrustmaster Run N Drive PlayStation Controller
    (0x044f, 0xd009, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Thrustmaster Run N Drive PlayStation Controller
    (0x044f, 0xd00e, [1, 2, 0, 3, 4, 5, N, N, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 5, 3, 4]), // Thrustmaster eSwap Pro Controller
    (0x046d, 0xc20a, [0, 1, 3, 4, 6, 5, 7, 2, 8, N, N, N, N, N, N, N, N], [0, 1, 3, 4, N, N]), // Logitech WingMan RumblePad
    (0x046d, 0xc211, [0, 1, 3, 4, 6, 7, 9, 10, 2, 8, 5, N, N, N, N, N, N], [0, 1, 3, 4, N, N]), // Logitech WingMan RumblePad
    (0x046d, 0xc216, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, N, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Logitech Dual Action
    (0x046d, 0xc218, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, N, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Logitech RumblePad 2
    (0x046d, 0xc219, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, N, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Logitech RumblePad 2
    (0x046d, 0xc21d, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // Logitech F310
    (0x046d, 0xc21e, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // Logitech F510
    (0x046d, 0xc21f, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // Logitech F710
    (0x046d, 0xcad1, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, N, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Logitech Chillstream
    (0x046d, 0xcad2, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, N, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Precision Controller
    (0x0810, 0x0001, [2, 1, 3, 0, 6, 7, 4, 5, 8, 9, N, 10, 11, N, N, N, N], [0, 1, 3, 2, N, N]), // Twin PlayStation Adapter
    (0x0810, 0x0003, [2, 1, 3, 0, 6, 7, 4, 5, 8, 9, N, 10, 11, N, N, N, N], [0, 1, 3, 2, N, N]), // USB Gamepad
    (0x0955, 0x7210, [0, 1, 2, 3, 4, 5, N, N, N, 7, 13, 8, 9, N, N, N, N], [0, 1, 2, 3, 5, 4]), // NVIDIA Controller
    (0x0955, 0x7214, [0, 1, 2, 3, 4, 5, N, N, 14, 6, 16, 7, 8, N, N, N, N], [0, 1, 2, 5, 3, 4]), // NVIDIA Controller
    (0x0c12, 0x0005, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, N, 10, 11, N, N, N, N], [0, 1, 3, 2, N, N]), // Manta DualShock 2
    (0x0c12, 0x0e10, [1, 2, 0, 3, 4, 5, N, N, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 5, 3, 4]), // Zeroplus P4
    (0x0c12, 0x0e16, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 5, N, N]), // PS3 Controller
    (0x0c12, 0x0e20, [1, 2, 0, 3, 4, 5, N, N, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 5, 3, 4]), // Brook Mars PS4 Controller
    (0x0c12, 0x0e21, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Brook Mars PS4 Controller
    (0x0c12, 0x0e30, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Brook Audio Fighting Board PS3 Controller
    (0x0c12, 0x0e31, [1, 2, 0, 3, 4, 5, N, N, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 5, 3, 4]), // Brook Audio Fighting Board PS4 Controller
    (0x0c12, 0x1e10, [1, 2, 0, 3, 4, 5, N, N, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 5, 3, 4]), // Zeroplus P4
    (0x0c12, 0x2e18, [1, 2, 0, 3, 4, 5, N, N, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 5, 3, 4]), // Zeroplus PS4 Controller
    (0x0e6f, 0x011e, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Rock Candy PS3 Controller
    (0x0e6f, 0x011f, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // Rock Candy
    (0x0e6f, 0x0128, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, N, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // PDP PS3 Rock Candy Controller
    (0x0e6f, 0x012f, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // PDP PS3 Controller
    (0x0e6f, 0x0130, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // EA Sports PS3 Controller
    (0x0e6f, 0x0131, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // PDP EA Sports Controller
    (0x0e6f, 0x0139, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // Afterglow Xbox One Controller
    (0x0e6f, 0x0146, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // Rock Candy Xbox One Controller
    (0x0e6f, 0x0164, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // PDP Battlefield One
    (0x0e6f, 0x0180, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Faceoff Pro Nintendo Switch Controller
    (0x0e6f, 0x0181, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Faceoff Deluxe Pro Nintendo Switch Controller
    (0x0e6f, 0x0184, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Faceoff Deluxe Nintendo Switch Controller
    (0x0e6f, 0x0185, [1, 0, 2, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // PDP Fightpad Pro Gamecube Controller
    (0x0e6f, 0x0187, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Rock Candy Nintendo Switch Controller
    (0x0e6f, 0x0188, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Afterglow Deluxe Nintendo Switch Controller
    (0x0e6f, 0x0213, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // Afterglow Xbox 360 Controller
    (0x0e6f, 0x0214, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // PS3 Controller
    (0x0e6f, 0x02a7, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // PDP Raven Black Xbox One Controller
    (0x0e6f, 0x02a8, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, N, N, N, N], [0, 1, 2, 3, N, N]), // PDP Xbox One Controller
    (0x0e6f, 0x02b2, [0, 1, 2, 3, 4, 5, N, N, 6, 7, N, 9, 10, 12, 13, 14, 15], [0, 1, 3, 4, 2, 5]), // PDP Xbox One Controller
    (0x0e6f, 0x02b8, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // PDP Afterglow Xbox One Controller
    (0x0e6f, 0x02c8, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // PDP Kingdom Hearts Controller
    (0x0e6f, 0x02d7, [0, 1, 2, 3, 4, 5, N, N, 6, 7, N, 9, 10, 14, 13, 14, 13], [0, 1, 3, 4, 2, 5]), // PDP Black Camo Xbox Series Controller
    (0x0e6f, 0x02d8, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // PDP Xbox Series Controller
    (0x0e6f, 0x02da, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // Logic3 Afterglow Xbox Series Controller
    (0x0e6f, 0x02ef, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // PDP Xbox Series Kinetic Controller
    (0x0e6f, 0x02f1, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // PDP Xbox Atomic
    (0x0e6f, 0x0301, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // Logic3 Controller
    (0x0e6f, 0x0315, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // Xbox 360 Controller
    (0x0e6f, 0x0401, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // Gamestop Logic3 Controller
    (0x0e6f, 0x0413, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // Xbox Controller
    (0x0e6f, 0x1113, [2, 3, 1, 0, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Saffun Controller
    (0x0e6f, 0xf501, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // Logic3 Gamepad
    (0x0f0d, 0x0009, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Natec Genesis P44
    (0x0f0d, 0x0011, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Hori Real Arcade Pro 3
    (0x0f0d, 0x004d, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Hori Gem Pad 3
    (0x0f0d, 0x005e, [1, 2, 0, 3, 4, 5, N, N, 8, 9, 12, N, N, N, N, N, N], [0, 1, 2, 5, 3, 4]), // Hori Fighting Commander 4 PS4 Controller
    (0x0f0d, 0x005f, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, N, N, N, N, N, N], [0, 1, 2, 3, N, N]), // Hori Fighting Commander 4 PS3 Controller
    (0x0f0d, 0x0066, [1, 2, 0, 3, 4, 5, N, N, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 5, 3, 4]), // Horipad 4 PS4 Controller
    (0x0f0d, 0x0067, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // Horipad One
    (0x0f0d, 0x006a, [1, 2, 0, 3, 4, 5, N, N, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 5, 3, 4]), // Hori Real Arcade Pro 4
    (0x0f0d, 0x006b, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Hori Real Arcade Pro 4
    (0x0f0d, 0x006d, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, N, N]), // Hori EDGE 301
    (0x0f0d, 0x006e, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Horipad 4 PS3 Controller
    (0x0f0d, 0x0084, [1, 2, 0, 3, 4, 5, N, N, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 5, 3, 4]), // Hori Fighting Commander
    (0x0f0d, 0x0085, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Hori Fighting Commander PS3 Controller
    (0x0f0d, 0x0086, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, N, N, N, N], [0, 1, 2, 3, N, N]), // Hori Fighting Commander Xbox 360 Controller
    (0x0f0d, 0x00aa, [2, 1, 3, 0, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Hori Real Arcade Pro for Nintendo Switch
    (0x0f0d, 0x00c1, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Horipad Nintendo Switch Controller
    (0x0f0d, 0x00ee, [1, 2, 0, 3, 4, 5, N, N, 8, 9, 13, 10, 11, N, N, N, N], [0, 1, 2, 5, 3, 4]), // Horipad Mini 4
    (0x0f0d, 0x00fb, [2, 1, 3, 0, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Hori Hatsune Miku 39S
    (0x0f0d, 0x0150, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // Hori Fighting Commander Octa Xbox One
    (0x0f0d, 0x0185, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // Hori Switch Split Pad Pro
    (0x0f0d, 0x01ab, [0, 1, 3, 4, 6, 7, N, N, 10, 11, 12, 13, 14, N, N, N, N], [0, 1, 2, 3, 5, 4]), // Horipad Steam
    (0x1038, 0x1430, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // SteelSeries Stratus Duo
    (0x1038, 0x1431, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // SteelSeries Stratus Duo
    (0x11c0, 0x4001, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 5, N, N]), // PS4 Controller
    (0x11c0, 0x5503, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Acrux Gamepad
    (0x11c0, 0x9105, [2, 1, 3, 0, 4, 5, 6, 7, 8, 9, N, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Torid
    (0x12bd, 0xc003, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, N, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Joypad Alpha Shock
    (0x146b, 0x0609, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // Nacon Asymmetric PS4 Controller
    (0x146b, 0x0902, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, N, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Bigben
    (0x146b, 0x0c01, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Nacon GC400ES
    (0x146b, 0x0d01, [1, 2, 0, 3, 4, 5, N, N, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 5, 3, 4]), // Revolution Pro Controller
    (0x146b, 0x0d13, [1, 2, 0, 3, 4, 5, N, N, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 5, 3, 4]), // Revolution Pro Controller 3
    (0x146b, 0x5500, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Bigben Interactive Gamepad
    (0x1532, 0x0401, [1, 2, 0, 3, 4, 5, N, N, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 5, 3, 4]), // Razer Panthera PS4 Controller
    (0x1532, 0x0402, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Razer Panthera PS3 Controller
    (0x1532, 0x0705, [0, 1, 3, 4, 6, 7, N, N, 10, 11, 21, 13, 14, N, N, N, N], [0, 1, 2, 3, 5, 4]), // Razer Raiju Mobile
    (0x1532, 0x0900, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 2, 3, 5, 4]), // Razer Serval
    (0x1532, 0x0a03, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // Razer Wildcat
    (0x1532, 0x0a14, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // Razer Wolverine Ultimate Xbox Controller
    (0x1532, 0x0a29, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // Razer Wolverine V2 Xbox Controller
    (0x1532, 0x1000, [1, 2, 0, 3, 4, 5, N, N, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 5, 3, 4]), // Razer Raiju
    (0x1532, 0x1008, [1, 2, 0, 3, 4, 5, N, N, 8, 9, 13, 10, 11, N, N, N, N], [0, 1, 2, 5, 3, 4]), // Razer Panthera PS4 Evo Arcade Stick
    (0x1532, 0x100b, [1, 2, 0, 3, 4, 5, N, N, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 5, 3, 4]), // Razer Wolverine PS5 Controller
    (0x1532, 0x1100, [1, 2, 0, 3, 4, 5, N, N, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 5, 3, 4]), // Razer Raion PS4 Fightpad
    (0x18d1, 0x9400, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 2, 3, 5, 4]), // Google Stadia Controller
    (0x1949, 0x0419, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 10, 11, N, N, N, N], [0, 1, 2, 5, 3, 4]), // Amazon Luna Controller
    (0x1a34, 0x0809, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, N, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // SL6566
    (0x1a34, 0x0836, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // PS3 Controller
    (0x1a34, 0xf705, [1, 2, 0, 3, N, 7, N, N, N, 9, N, N, N, 12, 14, 15, 13], [0, 1, 5, 2, 3, 4]), // HuiJia GameCube Adapter
    (0x20d6, 0x2002, [0, 1, 2, 3, 4, 5, N, N, 7, 6, N, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // PowerA Xbox One Controller
    (0x20d6, 0x2005, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // PowerA Xbox Series Controller
    (0x20d6, 0x200b, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // PowerA Xbox Series Controller
    (0x20d6, 0x200f, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 7, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // PowerA Xbox Series Controller
    (0x20d6, 0x2065, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // PowerA Xbox Series Controller
    (0x20d6, 0x2802, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // PowerA Xbox One Controller
    (0x20d6, 0x4001, [0, 1, 2, 3, 4, 5, N, N, 6, 7, N, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // PowerA Fusion Pro 2 Controller
    (0x20d6, 0x4002, [0, 1, 2, 3, 4, 5, N, N, 6, 7, N, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // PowerA Xbox One Spectra Infinity
    (0x20d6, 0x4005, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // PowerA Advantage Xbox Series Controller
    (0x20d6, 0x792a, [1, 2, 0, 3, 4, 5, N, N, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 5, 3, 4]), // BDA PS4 Fightpad
    (0x20d6, 0xa710, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, N, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Mayflash Magic NS
    (0x20d6, 0xa711, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // PowerA Core Controller
    (0x20d6, 0xa712, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // PowerA Fusion Nintendo Switch Fight Pad
    (0x20d6, 0xa713, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // PowerA Nintendo Switch Controller
    (0x20d6, 0xa714, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // PowerA Spectra Nintendo Switch Controller
    (0x20d6, 0xca6d, [1, 2, 0, 3, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // PowerA Pro Ex
    (0x2563, 0x0523, [2, 1, 3, 0, 4, 5, 6, 7, 8, 9, N, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // ShanWan Gamepad
    (0x2563, 0x0526, [0, 1, 3, 4, 6, 7, N, N, 10, 11, 12, 13, 14, N, N, N, N], [0, 1, 2, 3, 5, 4]), // ShanWan Gamepad
    (0x2563, 0x0527, [0, 1, 3, 4, 6, 7, N, N, 10, 11, N, 13, 14, N, N, N, N], [0, 1, N, N, 5, 4]), // ShanWan Gamepad
    (0x2563, 0x0575, [2, 1, 3, 0, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // ShanWan Gamepad
    (0x2563, 0x0578, [2, 1, 3, 0, 4, 5, 6, 7, 8, 9, 12, N, N, N, N, N, N], [0, 1, 2, 3, N, N]), // Retro Fighters D6
    (0x2563, 0x057a, [2, 1, 3, 0, 4, 5, 6, 7, 8, 9, 12, 10, 11, N, N, N, N], [0, 1, 2, 3, N, N]), // Cosmic Byte Ares Controller
    (0x2dc8, 0x2000, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // 8BitDo Pro 2 Xbox Controller
    (0x2dc8, 0x200a, [0, 1, 2, 3, 4, 5, N, N, 6, 7, N, 9, 10, N, N, N, N], [0, 1, N, N, 2, 5]), // 8BitDo M30 Xbox Controller
    (0x2dc8, 0x2019, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // 8BitDo Ultimate Mini Wired Xbox Controller
    (0x2dc8, 0x2025, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // 8BitDo Ultimate C Xbox Controller
    (0x2dc8, 0x2101, [0, 1, 3, 4, 6, 7, N, N, 10, 11, 12, 13, 14, N, N, N, N], [0, 1, 2, 3, 5, 4]), // 8BitDo Xbox One SN30 Pro
    (0x2dc8, 0x3010, [1, 0, 4, 3, 6, 7, N, N, 10, 11, 12, 13, 14, N, N, N, N], [0, 1, 2, 3, 5, 4]), // 8BitDo Pro 2
    (0x2dc8, 0x3011, [0, 1, 3, 4, 6, 7, N, N, 10, 11, 12, 13, 14, N, N, N, N], [0, 1, 2, 3, 5, 4]), // 8BitDo Ultimate
    (0x2dc8, 0x3012, [0, 1, 3, 4, 6, 7, N, N, 10, 11, 12, 13, 14, N, N, N, N], [0, 1, 2, 3, 5, 4]), // 8BitDo Ultimate
    (0x2dc8, 0x3013, [0, 1, 3, 4, 6, 7, N, N, 10, 11, 12, 13, 14, N, N, N, N], [0, 1, 2, 3, 5, 4]), // 8BitDo Ultimate
    (0x2dc8, 0x3015, [0, 1, 3, 4, 6, 7, N, N, 10, 11, 12, 13, 14, N, N, N, N], [0, 1, 2, 3, 5, 4]), // 8BitDo Ultimate C
    (0x2dc8, 0x3016, [0, 1, 3, 4, 6, 7, N, N, 10, 11, 12, 13, 14, N, N, N, N], [0, 1, 2, 3, 5, 4]), // 8BitDo Ultimate C
    (0x2dc8, 0x3017, [0, 1, 3, 4, 6, 7, N, N, 10, 11, 12, 13, 14, N, N, N, N], [0, 1, 2, 3, 5, 4]), // 8BitDo Ultimate C
    (0x2dc8, 0x301d, [0, 1, 3, 4, 6, 7, N, N, 10, 11, 12, 13, 14, N, N, N, N], [0, 1, 2, 3, 5, 4]), // 8BitDo Ultimate 2C
    (0x2dc8, 0x3100, [0, 1, 3, 4, 6, 7, 8, 9, 10, 11, 2, 13, 14, N, N, N, N], [0, 1, 2, 3, N, N]), // 8BitDo Adapter
    (0x2dc8, 0x3101, [1, 0, 4, 3, 6, 7, 8, 9, 10, 11, 2, 13, 14, N, N, N, N], [0, 1, 2, 3, N, N]), // 8BitDo Receiver
    (0x2dc8, 0x3102, [1, 0, 4, 3, 6, 7, 8, 9, 10, 11, 2, 13, 14, N, N, N, N], [0, 1, 2, 3, N, N]), // 8BitDo Receiver
    (0x2dc8, 0x3103, [1, 0, 4, 3, 6, 7, 8, 9, 10, 11, 2, 13, 14, N, N, N, N], [0, 1, 2, 3, N, N]), // 8BitDo Receiver
    (0x2dc8, 0x3104, [1, 0, 4, 3, 6, 7, 8, 9, 10, 11, 2, 13, 14, N, N, N, N], [0, 1, 2, 3, N, N]), // 8BitDo Receiver
    (0x2dc8, 0x3106, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // 8BitDo Ultimate
    (0x2dc8, 0x310a, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // 8BitDo Ultimate 2C
    (0x2dc8, 0x310b, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // 8BitDo Ultimate 2
    (0x2dc8, 0x5006, [0, 1, 3, 4, 6, 7, 8, 9, 10, 11, 2, N, N, N, N, N, N], [0, 1, 2, 3, N, N]), // 8BitDo M30
    (0x2dc8, 0x5101, [0, 1, 3, 4, N, 6, N, 7, 10, 11, N, N, N, N, N, N, N], [0, 1, 2, 3, N, N]), // 8BitDo M30
    (0x2dc8, 0x5107, [0, 1, 3, 4, 6, 7, N, 9, 10, 11, N, N, N, N, N, N, N], [0, 1, 2, 3, 8, N]), // 8BitDo P30
    (0x2dc8, 0x5111, [1, 0, 4, 3, 6, 7, 8, 9, 10, 11, 12, 13, 14, N, N, N, N], [0, 1, 2, 3, N, N]), // 8BitDo Lite SE
    (0x2dc8, 0x5112, [1, 0, 4, 3, 6, 7, N, N, 10, 11, 12, 13, 14, N, N, N, N], [0, 1, 2, 3, 5, 4]), // 8BitDo Lite 2
    (0x2dc8, 0x6000, [1, 0, 4, 3, 6, 7, 8, 9, 10, 11, 12, 13, 14, N, N, N, N], [0, 1, 2, 3, N, N]), // 8BitDo SF30 Pro
    (0x2dc8, 0x6001, [1, 0, 4, 3, 6, 7, 8, 9, 10, 11, N, 13, 14, N, N, N, N], [0, 1, 2, 3, N, N]), // 8BitDo SN30 Pro
    (0x2dc8, 0x6002, [1, 0, 4, 3, 6, 7, 8, 9, 10, 11, 12, 13, 14, N, N, N, N], [0, 1, 2, 3, N, N]), // 8BitDo SN30 Pro Plus
    (0x2dc8, 0x6006, [1, 0, 4, 3, 6, 7, N, N, 10, 11, 12, 13, 14, N, N, N, N], [0, 1, 2, 3, 5, 4]), // 8BitDo Pro 2
    (0x2dc8, 0x6007, [1, 0, 4, 3, 6, 7, N, N, 10, 11, N, 13, 14, N, N, N, N], [0, 1, 2, 3, 5, 4]), // 8BitDo Ultimate
    (0x2dc8, 0x6009, [1, 0, 4, 3, 6, 7, N, N, 10, 11, 12, 13, 14, N, N, N, N], [0, 1, 2, 3, 5, 4]), // 8BitDo Pro 3
    (0x2dc8, 0x6012, [0, 1, 3, 4, 6, 7, N, N, 10, 11, 12, 13, 14, N, N, N, N], [0, 1, 2, 3, 5, 4]), // 8BitDo Ultimate 2
    (0x2dc8, 0x6101, [1, 0, 4, 3, 6, 7, 8, 9, 10, 11, N, 13, 14, N, N, N, N], [0, 1, 3, 4, N, N]), // 8BitDo SN30 Pro
    (0x2dc8, 0x6728, [0, 1, 3, 4, 8, 6, 9, 7, N, 10, N, N, N, N, N, N, N], [0, 1, 2, 3, N, N]), // 8BitDo S30
    (0x2dc8, 0x9000, [1, 0, 4, 3, 6, 7, N, N, 10, 11, N, 13, 14, N, N, N, N], [0, 1, 2, 3, 4, 5]), // 8BitDo FC30 Pro
    (0x2dc8, 0x9001, [1, 0, 4, 3, 6, 7, N, N, 10, 11, N, 13, 14, N, N, N, N], [0, 1, 2, 3, 4, 5]), // 8BitDo NES30 Pro
    (0x2dc8, 0x9012, [1, 0, 4, 3, 6, 7, 8, 9, 10, 11, N, 13, 14, N, N, N, N], [0, 1, 3, 4, N, N]), // 8BitDo SN30 Pro
    (0x2dc8, 0x9015, [1, 0, 4, 3, 6, 7, 8, 9, 10, 11, N, 13, 14, N, N, N, N], [0, 1, 2, 3, N, N]), // 8BitDo N30 Pro 2
    (0x2dc8, 0x9020, [1, 0, 4, 3, 6, 7, 8, 9, 10, 11, 12, N, N, N, N, N, N], [0, 1, 2, 3, N, N]), // 8BitDo Micro
    (0x3537, 0x1004, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // GameSir T4 Kaleid
    (0x3537, 0x1007, [0, 1, 3, 4, 6, 7, N, N, 10, 11, 12, 13, 14, N, N, N, N], [0, 1, 2, 3, 5, 4]), // Anbernic RG P01
    (0x3537, 0x100b, [0, 1, 2, 3, 4, 5, N, N, 6, 7, 8, 9, 10, N, N, N, N], [0, 1, 3, 4, 2, 5]), // GameSir Cyclone 2
    (0x3537, 0x1058, [0, 1, 3, 4, 6, 7, N, N, 10, 11, 12, 13, 14, N, N, N, N], [0, 1, 2, 3, 5, 4]), // GameSir K1
    (0x3537, 0x1094, [0, 1, 3, 4, 6, 7, N, N, 10, 11, 12, 13, 14, N, N, N, N], [0, 1, 2, 3, 5, 4]), // GameSir Tegenaria Lite
    (0x3537, 0x1097, [0, 1, 3, 4, 6, 7, N, N, 10, 11, 12, 13, 14, N, N, N, N], [0, 1, 2, 3, 5, 4]), // GameSir Kaleid Flux
];
