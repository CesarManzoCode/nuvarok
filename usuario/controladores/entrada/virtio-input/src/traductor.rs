//! De los sucesos de evdev a `Suceso`, y qué clase de aparato es.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::entrada::{
    Capacidades, Contacto, InfoAparato, InfoEje, Lapiz, PASOS_RUEDA, Salida, Suceso, Superficie, boton, clase,
    eje, luz,
};
use controlador::{Causa, Fallo};

use crate::codigos::*;

const RANURAS: usize = 32;

#[derive(Clone, Copy)]
pub struct Eje {
    pub codigo: u16,
    pub minimo: i32,
    pub maximo: i32,
    pub plano: i32,
    pub resolucion: i32,
}

/// Lo que el aparato dice de sí mismo.
pub struct Descripcion {
    pub nombre: String,
    pub fabricante: u16,
    pub producto: u16,
    pub version: u16,
    pub propiedades: [u8; 128],
    pub teclas: [u8; 128],
    pub relativos: [u8; 128],
    pub absolutos: [u8; 128],
    pub luces: [u8; 128],
    pub ejes: Vec<Eje>,
}

#[derive(Clone, Copy, Default)]
struct Dedo {
    /// `None` si no hay nada en la ranura.
    id: Option<u32>,
    x: i32,
    y: i32,
}

pub struct Traductor {
    d: Descripcion,
    clase: u32,
    /// Tiene contactos por ranuras (protocolo de varios dedos).
    multiple: bool,
    dx: i32,
    dy: i32,
    rueda: i32,
    rueda_horizontal: i32,
    x: i32,
    y: i32,
    movido: bool,
    dedos: [Dedo; RANURAS],
    ranura: usize,
    tocados: bool,
    lapiz: Lapiz,
    lapiz_cambio: bool,
    /// Se perdieron sucesos: hasta el próximo informe no se cree nada.
    descartando: bool,
}

fn gamepad(codigo: u16) -> Option<u16> {
    Some(match codigo {
        0x130 => boton::SUR,
        0x131 => boton::ESTE,
        0x133 => boton::NORTE,
        0x134 => boton::OESTE,
        0x136 => boton::L1,
        0x137 => boton::R1,
        0x138 => boton::L2,
        0x139 => boton::R2,
        0x13a => boton::SELECCION,
        0x13b => boton::INICIO,
        0x13c => boton::GUIA,
        0x13d => boton::L3,
        0x13e => boton::R3,
        _ => return None,
    })
}

/// Los botones de ratón de evdev, desde `BTN_LEFT`.
fn de_raton(codigo: u16) -> Option<u16> {
    Some(match codigo {
        0x110 => boton::IZQUIERDO,
        0x111 => boton::DERECHO,
        0x112 => boton::MEDIO,
        0x113 | 0x116 => boton::ATRAS,
        0x114 | 0x115 => boton::ADELANTE,
        _ => return None,
    })
}

fn de_boton(codigo: u16) -> Option<u16> {
    if !(BTN_MISC..0x160).contains(&codigo) || (BTN_TOOL_PEN..0x150).contains(&codigo) {
        return None;
    }
    de_raton(codigo).or_else(|| gamepad(codigo)).or(Some(boton::GENERICO + (codigo - BTN_MISC)))
}

fn de_eje(codigo: u16) -> u16 {
    match codigo {
        0x00 => eje::X,
        0x01 => eje::Y,
        0x02 => eje::Z,
        0x03 => eje::RX,
        0x04 => eje::RY,
        0x05 => eje::RZ,
        0x06 => eje::DESLIZADOR,
        0x07 => eje::TIMON,
        0x08 => eje::DIRECCION,
        0x09 => eje::ACELERADOR,
        0x0a => eje::FRENO,
        0x10 => eje::CRUZ_X,
        0x11 => eje::CRUZ_Y,
        otro => eje::GENERICO + otro,
    }
}

impl Traductor {
    pub fn nuevo(d: Descripcion) -> Result<Traductor, Fallo> {
        let tecla = |c| bit(&d.teclas, c);
        let hay_xy = bit(&d.absolutos, ABS_X) && bit(&d.absolutos, ABS_Y);
        let multiple = bit(&d.absolutos, ABS_MT_SLOT) && bit(&d.absolutos, ABS_MT_POSITION_X);
        let mando = (BTN_JOYSTICK..BTN_SOUTH + 16).any(tecla);
        let mut c = 0;
        // Con las letras o la barra es un teclado; con otras teclas sueltas, multimedia.
        if tecla(30) || tecla(57) {
            c |= clase::TECLADO;
        } else if (1..BTN_MISC).any(tecla) {
            c |= clase::MULTIMEDIA;
        }
        if bit(&d.relativos, REL_X) || bit(&d.relativos, REL_WHEEL) {
            c |= clase::RATON;
        }
        if mando {
            c |= clase::MANDO;
        } else if tecla(BTN_TOOL_PEN) {
            c |= clase::LAPIZ | clase::TABLETA;
        } else if multiple || (hay_xy && bit(&d.propiedades, PROPIEDAD_DIRECTA)) {
            c |= clase::PANTALLA;
        } else if hay_xy {
            // Un puntero que dice dónde está, como la tableta de QEMU.
            c |= clase::RATON;
        }
        if c == 0 {
            return Err(Fallo::nuevo(Causa::NoSoportado, "no es un teclado, puntero, pantalla ni mando"));
        }
        Ok(Traductor {
            d,
            clase: c,
            multiple,
            dx: 0,
            dy: 0,
            rueda: 0,
            rueda_horizontal: 0,
            x: 0,
            y: 0,
            movido: false,
            dedos: [Dedo::default(); RANURAS],
            ranura: 0,
            tocados: false,
            lapiz: Lapiz::default(),
            lapiz_cambio: false,
            descartando: false,
        })
    }

    pub fn olvidar(&mut self) {
        (self.dx, self.dy, self.rueda, self.rueda_horizontal) = (0, 0, 0, 0);
        self.dedos = [Dedo::default(); RANURAS];
        (self.movido, self.tocados, self.lapiz_cambio, self.descartando) = (false, false, false, false);
        self.lapiz = Lapiz::default();
    }

    /// Las luces de `luz::*` que tiene.
    pub fn luces(&self) -> u32 {
        let tabla = [luz::BLOQ_NUM, luz::BLOQ_MAYUS, luz::BLOQ_DESPL, luz::COMPOSICION, luz::KANA];
        tabla.iter().enumerate().filter(|(i, _)| bit(&self.d.luces, *i as u16)).fold(0, |s, (_, l)| s | l)
    }

    fn de_codigo(&self, codigo: u16) -> Option<&Eje> {
        self.d.ejes.iter().find(|e| e.codigo == codigo)
    }

    fn info_eje(&self, codigo: u16, eje_: u16) -> InfoEje {
        self.de_codigo(codigo).map_or(InfoEje::default(), |e| InfoEje {
            eje: eje_,
            minimo: e.minimo,
            maximo: e.maximo,
            zona_muerta: e.plano,
            resolucion: e.resolucion,
        })
    }

    pub fn describir(&self) -> String {
        format!("virtio-input {} ({:04x}:{:04x}), clase {:#x}", self.d.nombre, self.d.fabricante, self.d.producto, self.clase)
    }

    pub fn info(&self) -> InfoAparato {
        let mando = self.clase & clase::MANDO != 0;
        let superficie = (!mando && bit(&self.d.absolutos, ABS_X)).then(|| Superficie {
            x: self.info_eje(ABS_X, eje::X),
            y: self.info_eje(ABS_Y, eje::Y),
        });
        let superficie = if self.multiple {
            Some(Superficie {
                x: self.info_eje(ABS_MT_POSITION_X, eje::X),
                y: self.info_eje(ABS_MT_POSITION_Y, eje::Y),
            })
        } else {
            superficie
        };
        let ejes = if mando {
            self.d.ejes.iter().map(|e| self.info_eje(e.codigo, de_eje(e.codigo))).collect()
        } else {
            Vec::new()
        };
        let contactos = match self.de_codigo(ABS_MT_SLOT) {
            Some(e) if self.multiple => e.maximo.clamp(0, RANURAS as i32 - 1) as u8 + 1,
            _ => u8::from(self.clase & clase::PANTALLA != 0),
        };
        InfoAparato {
            id: 1,
            clase: self.clase,
            nombre: self.d.nombre.clone(),
            fabricante: self.d.fabricante,
            producto: self.d.producto,
            version: self.d.version,
            capacidades: Capacidades {
                botones: (BTN_MISC..0x160).filter(|&c| bit(&self.d.teclas, c)).filter_map(de_boton).collect(),
                ejes,
                superficie,
                contactos,
                presion: bit(&self.d.absolutos, ABS_PRESSURE),
                inclinacion: bit(&self.d.absolutos, ABS_TILT_X),
                luces: self.luces(),
                ..Capacidades::default()
            },
            ..InfoAparato::default()
        }
    }

    fn tecla_o_boton(&mut self, codigo: u16, valor: i32, salida: &mut Salida) {
        // 2 es la repetición: la pone el servicio.
        if valor == 2 {
            return;
        }
        let abajo = valor != 0;
        if self.clase & clase::LAPIZ != 0 {
            match codigo {
                BTN_TOOL_PEN => self.lapiz.cerca = abajo,
                BTN_TOOL_RUBBER => (self.lapiz.cerca, self.lapiz.borrador) = (abajo, abajo),
                BTN_TOUCH => self.lapiz.tocando = abajo,
                BTN_STYLUS => self.lapiz.botones = self.lapiz.botones & !1 | u8::from(abajo),
                BTN_STYLUS2 => self.lapiz.botones = self.lapiz.botones & !2 | u8::from(abajo) << 1,
                _ => return self.suelto(codigo, abajo, salida),
            }
            self.lapiz_cambio = true;
            return;
        }
        if codigo == BTN_TOUCH && self.clase & clase::PANTALLA != 0 {
            if !self.multiple {
                self.dedos[0].id = abajo.then_some(0);
                self.tocados = true;
            }
            return;
        }
        self.suelto(codigo, abajo, salida);
    }

    fn suelto(&mut self, codigo: u16, presionado: bool, salida: &mut Salida) {
        if let Some(codigo) = de_boton(codigo) {
            salida.push((1, Suceso::Boton { codigo, presionado }));
        } else if let Some((pagina, uso)) = uso_de(codigo) {
            salida.push((1, Suceso::Tecla { pagina, uso, presionada: presionado }));
        }
    }

    fn absoluto(&mut self, codigo: u16, valor: i32, salida: &mut Salida) {
        if self.clase & clase::MANDO != 0 {
            salida.push((1, Suceso::Eje { eje: de_eje(codigo), valor }));
            return;
        }
        match codigo {
            ABS_X => (self.x, self.lapiz.x, self.movido) = (valor, valor, true),
            ABS_Y => (self.y, self.lapiz.y, self.movido) = (valor, valor, true),
            ABS_PRESSURE | ABS_TILT_X | ABS_TILT_Y => {
                if codigo == ABS_PRESSURE {
                    if let Some(e) = self.de_codigo(ABS_PRESSURE).filter(|e| e.maximo > e.minimo) {
                        let v = i64::from(valor.clamp(e.minimo, e.maximo)) - i64::from(e.minimo);
                        self.lapiz.presion = (v * 65535 / (i64::from(e.maximo) - i64::from(e.minimo))) as u16;
                    }
                } else {
                    // En grados.
                    let v = valor.clamp(-90, 90) as i16 * 100;
                    if codigo == ABS_TILT_X {
                        self.lapiz.inclinacion_x = v;
                    } else {
                        self.lapiz.inclinacion_y = v;
                    }
                }
                self.lapiz_cambio = true;
            }
            ABS_MT_SLOT => self.ranura = usize::try_from(valor).unwrap_or(RANURAS),
            ABS_MT_TRACKING_ID | ABS_MT_POSITION_X | ABS_MT_POSITION_Y => {
                if let Some(d) = self.dedos.get_mut(self.ranura) {
                    match codigo {
                        ABS_MT_TRACKING_ID => d.id = u32::try_from(valor).ok(),
                        ABS_MT_POSITION_X => d.x = valor,
                        _ => d.y = valor,
                    }
                    self.tocados = true;
                }
            }
            _ => salida.push((1, Suceso::Eje { eje: de_eje(codigo), valor })),
        }
    }

    fn cerrar_informe(&mut self, salida: &mut Salida) {
        if self.dx != 0 || self.dy != 0 {
            salida.push((1, Suceso::Movimiento { dx: self.dx, dy: self.dy }));
        }
        if self.rueda != 0 || self.rueda_horizontal != 0 {
            salida.push((1, Suceso::Rueda { vertical: self.rueda, horizontal: self.rueda_horizontal }));
        }
        (self.dx, self.dy, self.rueda, self.rueda_horizontal) = (0, 0, 0, 0);
        let movido = core::mem::take(&mut self.movido);
        if self.clase & clase::LAPIZ != 0 {
            if core::mem::take(&mut self.lapiz_cambio) || movido {
                salida.push((1, Suceso::Lapiz(self.lapiz)));
            }
        } else if self.clase & clase::PANTALLA != 0 {
            let tocados = core::mem::take(&mut self.tocados);
            if !self.multiple {
                (self.dedos[0].x, self.dedos[0].y) = (self.x, self.y);
            }
            if tocados || (movido && !self.multiple && self.dedos[0].id.is_some()) {
                let dedos = self
                    .dedos
                    .iter()
                    .filter_map(|d| {
                        let id = d.id?;
                        Some(Contacto { id, x: d.x, y: d.y, tocando: true, confianza: true, ..Contacto::default() })
                    })
                    .collect();
                salida.push((1, Suceso::Contactos { dedos, reloj_us: None }));
            }
        } else if movido {
            salida.push((1, Suceso::Posicion { x: self.x, y: self.y }));
        }
    }

    pub fn suceso(&mut self, tipo: u16, codigo: u16, valor: i32, salida: &mut Salida) {
        if tipo == EV_SYN {
            match codigo {
                SYN_DROPPED => {
                    self.olvidar();
                    self.descartando = true;
                    salida.push((1, Suceso::Perdidos));
                }
                SYN_REPORT if self.descartando => self.descartando = false,
                SYN_REPORT => self.cerrar_informe(salida),
                _ => {}
            }
            return;
        }
        if self.descartando {
            return;
        }
        let fina = |c| bit(&self.d.relativos, c);
        match (tipo, codigo) {
            // Los botones y teclas van antes que el movimiento de su informe
            // solo si no hay posición: se cierra lo pendiente primero.
            (EV_KEY, _) => {
                if self.movido && self.clase & (clase::RATON | clase::PANTALLA | clase::LAPIZ) == clase::RATON {
                    self.movido = false;
                    salida.push((1, Suceso::Posicion { x: self.x, y: self.y }));
                }
                self.tecla_o_boton(codigo, valor, salida);
            }
            (EV_REL, REL_X) => self.dx = self.dx.saturating_add(valor),
            (EV_REL, REL_Y) => self.dy = self.dy.saturating_add(valor),
            // Con rueda fina, los dientes enteros repiten lo mismo.
            (EV_REL, REL_WHEEL) if !fina(REL_WHEEL_HI_RES) => {
                self.rueda = self.rueda.saturating_add(valor.saturating_mul(PASOS_RUEDA));
            }
            (EV_REL, REL_HWHEEL) if !fina(REL_HWHEEL_HI_RES) => {
                self.rueda_horizontal = self.rueda_horizontal.saturating_add(valor.saturating_mul(PASOS_RUEDA));
            }
            (EV_REL, REL_WHEEL_HI_RES) => self.rueda = self.rueda.saturating_add(valor),
            (EV_REL, REL_HWHEEL_HI_RES) => self.rueda_horizontal = self.rueda_horizontal.saturating_add(valor),
            (EV_ABS, _) => self.absoluto(codigo, valor, salida),
            _ => {}
        }
    }
}
