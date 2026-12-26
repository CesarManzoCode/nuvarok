//! Los chipsets de Sunrise Point en adelante: cada comunidad tiene sus registros
//! de grupo (propiedad, estado y habilitación) y 2 o 4 registros por `pad`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use comun_buses::Estado;
use comun_buses::gpio::Pines;
use controlador::buses::acpi::AparatoAcpi;
use controlador::buses::gpio::{Disparo, Tiro};
use controlador::pci::Registros;
use controlador::{Causa, Fallo};

use crate::tablas::MODELOS;

/// Un grupo de hasta 32 pads con sus registros comunes.
pub struct Grupo {
    /// Índice de sus registros de estado, habilitación y propiedad de software.
    reg: u8,
    base: u16,
    largo: u8,
    /// Número de línea ACPI de su primer pad; negativo si no se nombra.
    gpio: i16,
    /// Primer registro de propietario.
    propietario: u8,
}

impl Grupo {
    pub const fn de(reg: u8, base: u16, largo: u8, gpio: i16, propietario: u8) -> Grupo {
        Grupo { reg, base, largo, gpio, propietario }
    }
}

pub struct Comunidad {
    pub barra: u8,
    pub padown: u16,
    pub bloqueo: u16,
    pub hostown: u16,
    pub estado: u16,
    pub habilitar: u16,
    pub primero: u16,
    pub cuantos: u16,
    pub grupos: &'static [Grupo],
}

/// Las comunidades de un aparato ACPI.
pub struct Juego {
    pub uid: &'static str,
    pub nombre: &'static str,
    pub comunidades: &'static [Comunidad],
}

pub struct Modelo {
    pub hid: &'static str,
    pub juegos: &'static [&'static Juego],
}

const REVID: usize = 0x000;
const PADBAR: usize = 0x00c;
const CFG0: usize = 0;
const CFG1: usize = 4;
const CFG2: usize = 8;

const RX_EVENTO: u32 = 3 << 25;
const RX_NIVEL: u32 = 0;
const RX_FLANCO: u32 = 1 << 25;
const RX_APAGADO: u32 = 2 << 25;
const RX_AMBOS: u32 = 3 << 25;
const FILTRO: u32 = 1 << 24;
const RX_INVERTIDO: u32 = 1 << 23;
const RUTAS: u32 = 0xf << 17;
const MODO: u32 = 0xf << 10;
const RX_APAGAR: u32 = 1 << 9;
const TX_APAGAR: u32 = 1 << 8;
const RX_ESTADO: u32 = 1 << 1;
const TX_ESTADO: u32 = 1;
const TIRO_ARRIBA: u32 = 1 << 13;
const TIRO: u32 = 7 << 10;
const TIRO_20K: u32 = 4 << 10;
const REBOTE: u32 = 0xf << 1;
const REBOTE_ENCENDIDO: u32 = 1;
/// Período del filtro de rebote, en ns.
const PERIODO_REBOTE_NS: u64 = 31_250;

struct Instancia {
    mapa: &'static Comunidad,
    regs: Registros,
    pads: usize,
    /// Registros por pad.
    anchura: usize,
    /// Desde esta revisión el propietario es un registro por pad.
    propietario_por_pad: bool,
}

pub struct Pch {
    nombre: &'static str,
    comunidades: Vec<Instancia>,
    cantidad: u32,
}

/// Dónde está una línea.
struct Lugar {
    comunidad: usize,
    grupo: &'static Grupo,
    bit: u32,
    /// Índice del pad dentro de la comunidad.
    pad: usize,
}

impl Pch {
    pub fn iniciar(acpi: &dyn AparatoAcpi, estado: &Estado) -> Result<Pch, Fallo> {
        let hid = acpi.hid();
        let Some(modelo) = MODELOS.iter().find(|m| m.hid == hid) else {
            return Err(Fallo::nuevo(Causa::NoSoportado, format!("GPIO {}: sin la disposición de sus pines", hid)));
        };
        let uid = acpi.uid();
        let juego = match modelo.juegos {
            [unico] => *unico,
            varios => *varios.iter().find(|j| j.uid == uid).ok_or_else(|| {
                Fallo::nuevo(Causa::NoSoportado, format!("GPIO {}: no se conoce la comunidad con _UID «{}»", hid, uid))
            })?,
        };
        Pch::montar(acpi, estado, juego.nombre, juego.comunidades)
    }

    /// Mapea las comunidades descritas en `mapas`.
    pub fn montar(acpi: &dyn AparatoAcpi, estado: &Estado, nombre: &'static str, mapas: &'static [Comunidad]) -> Result<Pch, Fallo> {
        let mut comunidades = Vec::new();
        let mut cantidad = 0u32;
        for mapa in mapas {
            let regs = comun_buses::acpi::registros(acpi, usize::from(mapa.barra), 0x400)?;
            let revision = regs.leer32(REVID);
            if revision == u32::MAX {
                return Err(Fallo::ausente("la comunidad GPIO"));
            }
            let revision = revision >> 16;
            let anchura = if revision >= 0x92 { 4 } else { 2 };
            let pads = regs.leer32(PADBAR) as usize;
            let fin = pads.saturating_add(usize::from(mapa.cuantos) * anchura * 4);
            if pads < 0x20 || pads % 4 != 0 || fin > regs.largo() {
                return Err(Fallo::protocolo(format!("PADBAR = {:#x} no cabe en {:#x} bytes", pads, regs.largo())));
            }
            for g in mapa.grupos {
                if g.gpio >= 0 {
                    cantidad = cantidad.max(g.gpio as u32 + u32::from(g.largo));
                }
            }
            estado.anotar(format!("comunidad en el recurso {}: revisión {:#x}, PADBAR {:#x}", mapa.barra, revision, pads));
            comunidades.push(Instancia { mapa, regs, pads, anchura, propietario_por_pad: revision >= 0x110 });
        }
        Ok(Pch { nombre, comunidades, cantidad })
    }

    fn lugar(&self, linea: u32) -> Result<Lugar, Fallo> {
        for (comunidad, c) in self.comunidades.iter().enumerate() {
            for grupo in c.mapa.grupos {
                let Ok(desde) = u32::try_from(grupo.gpio) else { continue };
                if let Some(bit) = linea.checked_sub(desde).filter(|b| *b < u32::from(grupo.largo)) {
                    let pad = usize::from(grupo.base.saturating_sub(c.mapa.primero)) + bit as usize;
                    return Ok(Lugar { comunidad, grupo, bit, pad });
                }
            }
        }
        Err(Fallo::nuevo(Causa::Argumento, format!("no hay una línea {}", linea)))
    }

    /// Desplazamiento del registro `reg` del pad; `None` si no tiene tantos.
    fn registro(c: &Instancia, l: &Lugar, reg: usize) -> Option<usize> {
        (reg < c.anchura * 4).then_some(c.pads + l.pad * c.anchura * 4 + reg)
    }

    fn leer_pad(&self, linea: u32, reg: usize) -> Result<u32, Fallo> {
        let l = self.lugar(linea)?;
        let c = &self.comunidades[l.comunidad];
        let en = Pch::registro(c, &l, reg).ok_or_else(|| Fallo::no_soportado("ese registro del pad"))?;
        let v = c.regs.leer32(en);
        if v == u32::MAX {
            return Err(Fallo::ausente("el registro del pad"));
        }
        Ok(v)
    }

    /// Escribe y comprueba: un pad bloqueado por el firmware ignora la escritura.
    fn cambiar_pad(&mut self, linea: u32, reg: usize, quitar: u32, poner: u32) -> Result<(), Fallo> {
        let v = self.leer_pad(linea, reg)?;
        let l = self.lugar(linea)?;
        let c = &self.comunidades[l.comunidad];
        let en = Pch::registro(c, &l, reg).ok_or_else(|| Fallo::no_soportado("ese registro del pad"))?;
        let nuevo = v & !quitar | poner;
        c.regs.escribir32(en, nuevo);
        let quedo = c.regs.leer32(en);
        // RX_ESTADO cambia con la línea.
        if (quedo ^ nuevo) & (quitar | poner) & !RX_ESTADO != 0 {
            return Err(Fallo::nuevo(
                Causa::Rechazado,
                format!("el pad está bloqueado: se escribió {:#010x} y quedó {:#010x}", nuevo, quedo),
            ));
        }
        Ok(())
    }

    fn bit_grupo(&self, linea: u32, que: fn(&Comunidad) -> u16) -> Option<(&Registros, usize, u32)> {
        let l = self.lugar(linea).ok()?;
        let c = &self.comunidades[l.comunidad];
        Some((&c.regs, usize::from(que(c.mapa)) + usize::from(l.grupo.reg) * 4, 1 << l.bit))
    }

    /// Si el software del sistema (y no el ACPI) recibe sus interrupciones.
    fn es_del_sistema(&self, linea: u32) -> bool {
        self.bit_grupo(linea, |m| m.hostown).is_some_and(|(r, en, bit)| r.leer32(en) & bit != 0)
    }

    /// A modo GPIO, sin rutas hacia SCI, SMI, NMI ni el IOxAPIC.
    fn a_gpio(&mut self, linea: u32) -> Result<(), Fallo> {
        let v = self.leer_pad(linea, CFG0)?;
        if v & (MODO | RUTAS) != 0 {
            self.cambiar_pad(linea, CFG0, MODO | RUTAS, 0)?;
        }
        Ok(())
    }
}

impl Pines for Pch {
    fn cantidad(&self) -> u32 {
        self.cantidad
    }

    fn disponible(&self, linea: u32) -> Result<(), Fallo> {
        let l = self.lugar(linea)?;
        let c = &self.comunidades[l.comunidad];
        let dueno = if c.propietario_por_pad {
            c.regs.leer32(usize::from(c.mapa.padown) + l.pad * 4) & 7
        } else {
            let en = usize::from(c.mapa.padown) + (usize::from(l.grupo.propietario) + l.bit as usize / 8) * 4;
            c.regs.leer32(en) >> (l.bit % 8 * 4) & 0xf
        };
        if dueno != 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("la línea {} es de otro dueño del chipset ({})", linea, dueno)));
        }
        Ok(())
    }

    fn leer(&self, linea: u32) -> Result<bool, Fallo> {
        let v = self.leer_pad(linea, CFG0)?;
        let bit = if v & TX_APAGAR == 0 { TX_ESTADO } else { RX_ESTADO };
        Ok(v & bit != 0)
    }

    fn escribir(&mut self, linea: u32, alto: bool) -> Result<(), Fallo> {
        self.a_gpio(linea)?;
        // El nivel queda puesto antes de encender el búfer de salida.
        self.cambiar_pad(linea, CFG0, TX_ESTADO, u32::from(alto))?;
        self.cambiar_pad(linea, CFG0, TX_APAGAR, 0)
    }

    fn entrada(&mut self, linea: u32, tiro: Tiro) -> Result<(), Fallo> {
        self.a_gpio(linea)?;
        self.cambiar_pad(linea, CFG0, RX_APAGAR, TX_APAGAR)?;
        match tiro {
            Tiro::Igual => Ok(()),
            Tiro::Ninguno => self.cambiar_pad(linea, CFG1, TIRO | TIRO_ARRIBA, 0),
            Tiro::Arriba => self.cambiar_pad(linea, CFG1, TIRO, TIRO_20K | TIRO_ARRIBA),
            Tiro::Abajo => self.cambiar_pad(linea, CFG1, TIRO | TIRO_ARRIBA, TIRO_20K),
        }
    }

    fn rebote(&mut self, linea: u32, us: u32) -> Result<(), Fallo> {
        let l = self.lugar(linea)?;
        if self.comunidades[l.comunidad].anchura < 4 {
            return Err(Fallo::no_soportado("el filtro de rebotes en este chipset"));
        }
        if us == 0 {
            self.cambiar_pad(linea, CFG2, REBOTE | REBOTE_ENCENDIDO, 0)?;
            return self.cambiar_pad(linea, CFG0, FILTRO, 0);
        }
        // El tiempo es 2^v períodos, con v de 3 a 15.
        let periodos = u64::from(us) * 1000 / PERIODO_REBOTE_NS;
        let v = 64 - periodos.max(1).saturating_sub(1).leading_zeros();
        if v > 15 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el filtro llega a 1 s, no a {} us", us)));
        }
        self.cambiar_pad(linea, CFG2, REBOTE, v.max(3) << 1 | REBOTE_ENCENDIDO)?;
        self.cambiar_pad(linea, CFG0, 0, FILTRO)
    }

    fn armar(&mut self, linea: u32, disparo: Disparo) -> Result<(), Fallo> {
        if !self.es_del_sistema(linea) {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("la línea {} está en modo ACPI: no puede interrumpir", linea)));
        }
        self.a_gpio(linea)?;
        self.cambiar_pad(linea, CFG0, RX_APAGAR, TX_APAGAR)?;
        let (evento, invertido) = match disparo {
            Disparo::FlancoSubida => (RX_FLANCO, 0),
            Disparo::FlancoBajada => (RX_FLANCO, RX_INVERTIDO),
            Disparo::AmbosFlancos => (RX_AMBOS, 0),
            Disparo::NivelAlto => (RX_NIVEL, 0),
            Disparo::NivelBajo => (RX_NIVEL, RX_INVERTIDO),
        };
        self.cambiar_pad(linea, CFG0, RX_EVENTO | RX_INVERTIDO, evento | invertido)?;
        self.reconocer(linea);
        self.habilitar(linea, true);
        Ok(())
    }

    fn desarmar(&mut self, linea: u32) {
        self.habilitar(linea, false);
        let _ = self.cambiar_pad(linea, CFG0, RX_EVENTO, RX_APAGADO);
        self.reconocer(linea);
    }

    fn habilitar(&mut self, linea: u32, si: bool) {
        if let Some((regs, en, bit)) = self.bit_grupo(linea, |m| m.habilitar) {
            regs.cambiar32(en, bit, if si { bit } else { 0 });
        }
    }

    fn reconocer(&mut self, linea: u32) {
        if let Some((regs, en, bit)) = self.bit_grupo(linea, |m| m.estado) {
            regs.escribir32(en, bit);
        }
    }

    fn pendientes(&mut self, salida: &mut Vec<u32>) {
        for c in &self.comunidades {
            for g in c.mapa.grupos {
                let Ok(desde) = u32::try_from(g.gpio) else { continue };
                let d = usize::from(g.reg) * 4;
                let estado = c.regs.leer32(usize::from(c.mapa.estado) + d);
                let mut vivos = estado & c.regs.leer32(usize::from(c.mapa.habilitar) + d);
                while vivos != 0 {
                    let bit = vivos.trailing_zeros();
                    vivos &= vivos - 1;
                    if bit < u32::from(g.largo) {
                        salida.push(desde.saturating_add(bit));
                    }
                }
            }
        }
    }

    fn guardar(&self, linea: u32) -> [u32; 4] {
        let leer = |reg| self.leer_pad(linea, reg).unwrap_or(u32::MAX);
        [leer(CFG0), leer(CFG1), leer(CFG2), u32::from(self.es_del_sistema(linea))]
    }

    fn restaurar(&mut self, linea: u32, guardado: [u32; 4]) {
        let [c0, c1, c2, del_sistema] = guardado;
        for (reg, v) in [(CFG2, c2), (CFG1, c1), (CFG0, c0)] {
            if v != u32::MAX {
                let _ = self.cambiar_pad(linea, reg, !RX_ESTADO, v & !RX_ESTADO);
            }
        }
        // El firmware puede devolver la línea al modo ACPI al despertar.
        if del_sistema != 0
            && let Some((regs, en, bit)) = self.bit_grupo(linea, |m| m.hostown)
        {
            regs.cambiar32(en, 0, bit);
        }
    }

    fn describir(&self) -> String {
        format!("Intel {}: {} comunidades, líneas hasta {}", self.nombre, self.comunidades.len(), self.cantidad)
    }
}
