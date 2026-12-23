//! `/dev/snd/timer`: los temporizadores globales de ALSA (el del sistema y el
//! de alta resolución), sobre un temporizador del núcleo.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;

use biblioteca as nv;
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, Instante, plazo_en};
use nv::{Temporizador, eprintln};

use super::{marca, poner_texto};
use crate::archivo::{Archivo, Estado, modo, numero_aparato};
use crate::errno::{Errno, Res};
use crate::espera::{Cola, esperar, ev};
use crate::hilo::Hilo;
use crate::reactor::{Observacion, Observador};
use crate::usuario::{self, Destino};

const SISTEMA: i32 = 0;
const ALTA_RESOLUCION: i32 = 3;
/// Nada se despierta más seguido que esto.
const PERIODO_MINIMO: u64 = 1_000_000;

fn resolucion(dispositivo: i32) -> u64 {
    if dispositivo == ALTA_RESOLUCION { 1 } else { 1_000_000 }
}

#[derive(Default)]
struct Interior {
    dispositivo: Option<i32>,
    con_marcas: bool,
    ticks: u32,
    /// `SNDRV_TIMER_PSFLG_AUTO`: sigue tras cada vencimiento.
    repetir: bool,
    marcha: bool,
    proximo: Option<Instante>,
    /// Ticks vencidos y sin leer.
    vencidos: u32,
}

pub struct Reloj {
    temporizador: Temporizador,
    interior: Mutex<Interior>,
    observacion: Mutex<Option<Observacion>>,
    cola: Cola,
}

impl Reloj {
    pub fn nuevo() -> Res<Arc<Reloj>> {
        let r = Arc::new(Reloj {
            temporizador: Temporizador::crear()?,
            interior: Mutex::new(Interior { ticks: 1, ..Interior::default() }),
            observacion: Mutex::new(None),
            cola: Cola::nueva(),
        });
        let quien: Arc<dyn Observador> = r.clone();
        let o = crate::reactor::observar(&r.temporizador, nv::interfaz::senales::VENCIDO, &quien)?;
        *r.observacion.tomar() = Some(o);
        Ok(r)
    }

    fn periodo(i: &Interior) -> u64 {
        (u64::from(i.ticks.max(1)) * resolucion(i.dispositivo.unwrap_or(SISTEMA))).max(PERIODO_MINIMO)
    }

    fn armar(&self, i: &mut Interior) {
        let en = Duracion::desde_ns(Reloj::periodo(i));
        i.proximo = Some(Instante::ahora().mas(en));
        if let Err(e) = self.temporizador.armar(plazo_en(en), 100_000) {
            eprintln!("linux: sonido: no se pudo armar el temporizador: {}", e.nombre());
        }
    }

    fn parar(&self, i: &mut Interior) {
        (i.marcha, i.proximo) = (false, None);
        if let Err(e) = self.temporizador.cancelar() {
            eprintln!("linux: sonido: no se pudo parar el temporizador: {}", e.nombre());
        }
    }
}

impl Observador for Reloj {
    fn paso(&self, _senales: u32) {
        {
            let mut i = self.interior.tomar();
            if !i.marcha || !i.proximo.is_some_and(Instante::vencido) {
                return;
            }
            i.vencidos = i.vencidos.saturating_add(i.ticks);
            if i.repetir {
                self.armar(&mut i);
            } else {
                (i.marcha, i.proximo) = (false, None);
            }
        }
        self.cola.despertar(ev::LECTURA);
    }
}

impl Archivo for Reloj {
    fn control(&self, _h: &Hilo, orden: u32, arg: u64) -> Res {
        if (orden >> 8) & 0xff != u32::from(b'T') {
            return Err(Errno::ENOTTY);
        }
        match orden & 0xff {
            // Versión del protocolo: 2.0.8.
            0x00 => usuario::escribir(arg, &(2i32 << 16 | 8))?,
            0x01 => {
                // `struct snd_timer_id`: clase, subclase, tarjeta, dispositivo
                // y subdispositivo. El que sigue al dado.
                let id = usuario::leer::<[i32; 5]>(arg)?;
                let (clase, dispositivo) = (id[0], id[3]);
                let siguiente = if clase < 0 || clase == 1 && dispositivo < SISTEMA {
                    Some(SISTEMA)
                } else {
                    (clase == 1 && dispositivo < ALTA_RESOLUCION).then_some(ALTA_RESOLUCION)
                };
                let r = siguiente.map_or([-1; 5], |d| [1, 0, -1, d, 0]);
                usuario::escribir(arg, &r)?;
            }
            0x02 | 0xa4 => {
                let v = usuario::leer::<i32>(arg)?;
                self.interior.tomar().con_marcas = v != 0;
            }
            0x10 => {
                let id = usuario::leer::<[i32; 5]>(arg)?;
                if id[0] != 1 || ![SISTEMA, ALTA_RESOLUCION].contains(&id[3]) {
                    return Err(Errno::ENODEV);
                }
                self.interior.tomar().dispositivo = Some(id[3]);
            }
            0x11 => {
                let d = self.interior.tomar().dispositivo.ok_or(Errno::EINVAL)?;
                let mut b = [0u8; 232];
                b[4..8].copy_from_slice(&(-1i32).to_le_bytes());
                poner_texto(&mut b[8..72], if d == SISTEMA { "system" } else { "hrtimer" });
                poner_texto(&mut b[72..152], if d == SISTEMA { "system timer" } else { "HR timer" });
                b[160..168].copy_from_slice(&resolucion(d).to_le_bytes());
                usuario::escribir_bytes(arg, &b)?;
            }
            0x12 => {
                // `struct snd_timer_params`: banderas y ticks.
                let [banderas, ticks] = usuario::leer::<[u32; 2]>(arg)?;
                let mut i = self.interior.tomar();
                if i.dispositivo.is_none() || ticks == 0 {
                    return Err(Errno::EINVAL);
                }
                (i.repetir, i.ticks, i.vencidos) = (banderas & 1 != 0, ticks, 0);
            }
            0x14 => {
                let vencidos = self.interior.tomar().vencidos;
                let mut s = [0u64; 12];
                [s[0], s[1]] = marca();
                s[3] = u64::from(vencidos.min(1)) << 32;
                usuario::escribir(arg, &s)?;
            }
            // START y CONTINUE.
            0xa0 | 0xa2 => {
                let mut i = self.interior.tomar();
                if i.dispositivo.is_none() {
                    return Err(Errno::EINVAL);
                }
                i.marcha = true;
                self.armar(&mut i);
            }
            // STOP y PAUSE.
            0xa1 | 0xa3 => self.parar(&mut self.interior.tomar()),
            _ => return Err(Errno::ENOTTY),
        }
        Ok(0)
    }

    fn leer(&self, h: &Hilo, _posicion: u64, d: &mut Destino<'_>, espera: bool) -> Res<usize> {
        let tamano = if self.interior.tomar().con_marcas { 32 } else { 8 };
        if d.restante() < tamano {
            return Err(Errno::EINVAL);
        }
        let (vencidos, dispositivo) = esperar(h, &[(&self.cola, ev::LECTURA)], None, || {
            let mut i = self.interior.tomar();
            if i.vencidos != 0 {
                Some(Ok((core::mem::take(&mut i.vencidos), i.dispositivo.unwrap_or(SISTEMA))))
            } else if !espera {
                Some(Err(Errno::EAGAIN))
            } else {
                None
            }
        })?;
        let mut e = [0u8; 32];
        if tamano == 32 {
            // `SNDRV_TIMER_EVENT_TICK`, la marca y los ticks.
            let [s, ns] = marca();
            e[0..4].copy_from_slice(&1u32.to_le_bytes());
            e[8..16].copy_from_slice(&s.to_le_bytes());
            e[16..24].copy_from_slice(&ns.to_le_bytes());
            e[24..28].copy_from_slice(&vencidos.to_le_bytes());
        } else {
            e[0..4].copy_from_slice(&(resolucion(dispositivo) as u32).to_le_bytes());
            e[4..8].copy_from_slice(&vencidos.to_le_bytes());
        }
        d.poner(&e[..tamano])
    }

    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        Ok(Estado {
            modo: modo::CARACTERES | 0o666,
            enlaces: 1,
            aparato_propio: numero_aparato(116, 33),
            tamano_bloque: 4096,
            ..Estado::default()
        })
    }

    fn listo(&self, _h: &Hilo) -> u32 {
        if self.interior.tomar().vencidos != 0 { ev::ENTRADA | ev::ENTRADA_NORMAL } else { 0 }
    }

    fn colas(&self) -> Vec<&Cola> {
        alloc::vec![&self.cola]
    }

    fn nombre(&self) -> String {
        String::from("/dev/snd/timer")
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}
