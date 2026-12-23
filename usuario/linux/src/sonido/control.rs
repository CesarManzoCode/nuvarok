//! `controlC0`: la tarjeta y sus controles de mezcla, que son los volúmenes y
//! el silencio de la salida predeterminada y de la entrada del servicio.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::{AtomicBool, Ordering};

use biblioteca as nv;
use nv::eprintln;
use nv::sinc::Mutex;
use sonido::ErrorSonido;

use super::{Tarjeta, poner_texto};
use crate::archivo::{Archivo, Estado, modo, numero_aparato};
use crate::errno::{Errno, Res};
use crate::espera::{Cola, esperar, ev};
use crate::hilo::Hilo;
use crate::usuario::{self, Destino};

/// Nombre y si es un interruptor. Su número es la posición más uno.
const CONTROLES: [(&str, bool); 3] =
    [("Master Playback Volume", false), ("Master Playback Switch", true), ("Capture Volume", false)];
/// `SNDRV_CTL_ELEM_IFACE_MIXER`.
const MEZCLADOR: u32 = 2;

pub struct Control {
    tarjeta: &'static Tarjeta,
    suscrito: AtomicBool,
    /// Controles que cambiaron y no se han leído.
    cambios: Mutex<VecDeque<usize>>,
    cola: Cola,
}

fn fallo(e: ErrorSonido) -> Errno {
    eprintln!("linux: sonido: falló el mezclador: {}", e);
    Errno::EIO
}

/// `struct snd_ctl_elem_id` (64 bytes) del control `i`.
fn identidad(i: usize, b: &mut [u8]) {
    b[..64].fill(0);
    b[0..4].copy_from_slice(&(i as u32 + 1).to_le_bytes());
    b[4..8].copy_from_slice(&MEZCLADOR.to_le_bytes());
    poner_texto(&mut b[16..60], CONTROLES[i].0);
}

/// El control que nombra una identidad: por número o por nombre.
fn buscar(b: &[u8]) -> Res<usize> {
    let palabra = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let numero = palabra(0) as usize;
    if numero != 0 {
        return (numero <= CONTROLES.len()).then(|| numero - 1).ok_or(Errno::ENOENT);
    }
    let nombre = b[16..60].split(|c| *c == 0).next().unwrap_or_default();
    CONTROLES
        .iter()
        .position(|c| c.0.as_bytes() == nombre && palabra(4) == MEZCLADOR && palabra(60) == 0)
        .ok_or(Errno::ENOENT)
}

impl Control {
    pub fn nuevo(tarjeta: &'static Tarjeta) -> Arc<Control> {
        Arc::new(Control { tarjeta, suscrito: AtomicBool::new(false), cambios: Mutex::new(VecDeque::new()), cola: Cola::nueva() })
    }

    fn salida(&self) -> Res<sonido::Salida> {
        let salidas = self.tarjeta.cliente.salidas().map_err(fallo)?;
        salidas
            .iter()
            .find(|s| s.predeterminada != 0)
            .or_else(|| salidas.iter().find(|s| s.utilizable != 0))
            .copied()
            .ok_or(Errno::ENODEV)
    }

    fn entrada(&self) -> Res<sonido::Entrada> {
        let entradas = self.tarjeta.cliente.entradas().map_err(fallo)?;
        entradas.iter().find(|e| e.utilizable != 0 && e.conectada()).copied().ok_or(Errno::ENODEV)
    }

    fn valor(&self, i: usize) -> Res<u64> {
        Ok(match i {
            0 => u64::from(self.salida()?.volumen),
            // El interruptor está puesto cuando suena.
            1 => u64::from(self.salida()?.silencio == 0),
            _ => u64::from(self.entrada()?.volumen),
        })
    }

    fn poner(&self, i: usize, v: u64) -> Res<()> {
        let t = &self.tarjeta.cliente;
        let v = v.min(100) as u32;
        match i {
            0 => drop(t.volumen(self.salida()?.id, v).map_err(fallo)?),
            1 => t.silencio(self.salida()?.id, v == 0).map_err(fallo)?,
            _ => drop(t.volumen_entrada(self.entrada()?.id, v).map_err(fallo)?),
        }
        let controles: Vec<Arc<Control>> = self.tarjeta.controles.tomar().iter().filter_map(Weak::upgrade).collect();
        for c in controles.iter().filter(|c| c.suscrito.load(Ordering::Relaxed)) {
            let mut cambios = c.cambios.tomar();
            if !cambios.contains(&i) {
                cambios.push_back(i);
            }
            drop(cambios);
            c.cola.despertar(ev::LECTURA);
        }
        Ok(())
    }

    /// `SNDRV_CTL_IOCTL_ELEM_INFO`.
    fn informar(&self, arg: u64) -> Res {
        let mut b = usuario::leer::<[u8; 272]>(arg)?;
        let i = buscar(&b)?;
        b.fill(0);
        identidad(i, &mut b);
        let interruptor = CONTROLES[i].1;
        // Tipo BOOLEAN o INTEGER, lectura y escritura, un valor.
        b[64..68].copy_from_slice(&(if interruptor { 1u32 } else { 2 }).to_le_bytes());
        b[68..72].copy_from_slice(&3u32.to_le_bytes());
        b[72..76].copy_from_slice(&1u32.to_le_bytes());
        b[88..96].copy_from_slice(&(if interruptor { 1u64 } else { 100 }).to_le_bytes());
        b[96..104].copy_from_slice(&1u64.to_le_bytes());
        usuario::escribir(arg, &b)?;
        Ok(0)
    }
}

impl Archivo for Control {
    fn control(&self, _h: &Hilo, orden: u32, arg: u64) -> Res {
        if (orden >> 8) & 0xff != u32::from(b'U') {
            return Err(Errno::ENOTTY);
        }
        match orden & 0xff {
            // Versión del protocolo: 2.0.10.
            0x00 => usuario::escribir(arg, &(2i32 << 16 | 10))?,
            0x01 => {
                let mut b = [0u8; 376];
                poner_texto(&mut b[8..24], "Nuvarok");
                poner_texto(&mut b[24..40], "Nuvarok");
                poner_texto(&mut b[40..72], "Nuvarok");
                poner_texto(&mut b[72..152], "Sonido de Nuvarok");
                poner_texto(&mut b[168..248], "Nuvarok");
                usuario::escribir_bytes(arg, &b)?;
            }
            0x10 => {
                // `struct snd_ctl_elem_list`.
                let mut l = usuario::leer::<[u64; 10]>(arg)?;
                let (desde, sitio) = ((l[0] as u32) as usize, (l[0] >> 32) as usize);
                let usados = CONTROLES.len().saturating_sub(desde).min(sitio);
                for n in 0..usados {
                    let mut b = [0u8; 64];
                    identidad(desde + n, &mut b);
                    usuario::escribir(l[2].saturating_add(64 * n as u64), &b)?;
                }
                l[1] = usados as u64 | (CONTROLES.len() as u64) << 32;
                usuario::escribir(arg, &l)?;
            }
            0x11 => return self.informar(arg),
            0x12 | 0x13 => {
                // `struct snd_ctl_elem_value`: identidad y el valor en 72.
                let id = usuario::leer::<[u8; 64]>(arg)?;
                let i = buscar(&id)?;
                let donde = arg.saturating_add(72);
                if orden & 0xff == 0x12 {
                    let mut b = [0u8; 64];
                    identidad(i, &mut b);
                    usuario::escribir(arg, &b)?;
                    usuario::escribir(donde, &self.valor(i)?)?;
                } else {
                    let nuevo = usuario::leer::<u64>(donde)?;
                    let cambio = nuevo != self.valor(i)?;
                    if cambio {
                        self.poner(i, nuevo)?;
                    }
                    return Ok(i64::from(cambio));
                }
            }
            0x16 => {
                let v = usuario::leer::<i32>(arg)?;
                if v < 0 {
                    usuario::escribir(arg, &i32::from(self.suscrito.load(Ordering::Relaxed)))?;
                } else {
                    self.suscrito.store(v != 0, Ordering::Relaxed);
                    if v == 0 {
                        self.cambios.tomar().clear();
                    }
                }
            }
            // Sin escalas en decibelios, ni `hwdep` ni `rawmidi`.
            0x1a => return Err(Errno::ENXIO),
            0x20 | 0x40 => usuario::escribir(arg, &-1i32)?,
            0x30 => {
                let v = usuario::leer::<i32>(arg)?;
                usuario::escribir(arg, &if v < 0 { 0i32 } else { -1 })?;
            }
            0x31 => {
                // `struct snd_pcm_info`: dispositivo, subdispositivo y sentido.
                let [dispositivo, subdispositivo, sentido] = usuario::leer::<[u32; 3]>(arg)?;
                if dispositivo != 0 || sentido > 1 {
                    return Err(Errno::ENXIO);
                }
                if subdispositivo >= 8 {
                    return Err(Errno::ENXIO);
                }
                let mut b = [0u8; 276];
                b[..4].copy_from_slice(&0i32.to_le_bytes());
                poner_texto(&mut b[4..68], "Nuvarok");
                poner_texto(&mut b[68..148], "Sonido de Nuvarok");
                poner_texto(&mut b[148..180], "subdevice #0");
                b[188..192].copy_from_slice(&8u32.to_le_bytes());
                b[192..196].copy_from_slice(&8u32.to_le_bytes());
                usuario::escribir(arg.saturating_add(12), &b)?;
            }
            // Qué subdispositivo se prefiere: da igual, todos mezclan.
            0x32 => {
                usuario::leer::<i32>(arg)?;
            }
            _ => return Err(Errno::ENOTTY),
        }
        Ok(0)
    }

    /// Un `struct snd_ctl_event` por control que cambió.
    fn leer(&self, h: &Hilo, _posicion: u64, d: &mut Destino<'_>, espera: bool) -> Res<usize> {
        if d.restante() < 72 {
            return Err(Errno::EINVAL);
        }
        let i = esperar(h, &[(&self.cola, ev::LECTURA)], None, || match self.cambios.tomar().pop_front() {
            Some(i) => Some(Ok(i)),
            None if !espera => Some(Err(Errno::EAGAIN)),
            None => None,
        })?;
        let mut e = [0u8; 72];
        // Tipo `ELEM`, máscara `VALUE`.
        e[4..8].copy_from_slice(&1u32.to_le_bytes());
        identidad(i, &mut e[8..]);
        d.poner(&e)
    }

    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        Ok(Estado {
            modo: modo::CARACTERES | 0o666,
            enlaces: 1,
            aparato_propio: numero_aparato(116, 0),
            tamano_bloque: 4096,
            ..Estado::default()
        })
    }

    fn listo(&self, _h: &Hilo) -> u32 {
        if self.cambios.tomar().is_empty() { 0 } else { ev::ENTRADA | ev::ENTRADA_NORMAL }
    }

    fn colas(&self) -> Vec<&Cola> {
        alloc::vec![&self.cola]
    }

    fn nombre(&self) -> String {
        String::from("/dev/snd/controlC0")
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}
