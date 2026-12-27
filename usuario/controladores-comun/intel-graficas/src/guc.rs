//! El GuC: el microcontrolador que desde DG2 reparte los trabajos entre los
//! motores, reinicia el que se cuelga y lleva la frecuencia y el reposo. Hay uno
//! por GT. Aquí se carga, se le dice qué hay y se le habla por su canal. También
//! autentica al HuC de su GT.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::espera;
use controlador::fallo::{Causa, Fallo};
use controlador::familias::video::Perfil;

use crate::cache;
use crate::chip::{Chip, Familia};
use crate::gt::{Clase, GDRST, Gt, Unidad, Version};
use crate::memoria::{Bufer, Gestor};
use crate::mmio::Mmio;
use crate::remedios::{Dg2, Guardado};
use crate::uc::{self, Imagen};

mod ads;
mod ct;
mod slpc;

use ads::Ads;
use ct::Canal;
use slpc::Frecuencia;

pub use ads::{CCS_MODE, RCU_MODE};

const ESTADO: u32 = 0xc000;
const ESTADO_EN_REINICIO: u32 = 1 << 0;
const LISTO: u32 = 0xf0;
const CONTROL: u32 = 0xc064;
const PARAMETROS: u32 = 0xc180;
const HUC_CARGADO: u32 = 0xc1dc;
const FIRMA: u32 = 0xc200;
const GT_PM_CONFIG: u32 = 0x13_816c;
const PMINTRMSK: u32 = 0xa168;
const GDRST_GUC: u32 = 1 << 3;
const CORTES: u32 = 0xa210;
/// El buzón por registros, antes de que haya canal.
const BUZON: u32 = 0x19_0240;
const BUZON_MEDIOS: u32 = 0x19_0310;

/// El registro de lo que hace el GuC: su cabecera, lo que anota, lo que deja si
/// se cae y lo que copia de un motor colgado.
const REGISTRO: u64 = (4 << 10) + (64 << 10) + (16 << 10) + (1 << 20);

const A_AUTENTICAR_HUC: u32 = 0x4000;
const A_PROGRAMAR: u32 = 0x1000;
const A_MODO: u32 = 0x1001;
const A_POLITICAS: u32 = 0x100b;
const A_REGISTRAR: u32 = 0x4502;
const A_DAR_DE_BAJA: u32 = 0x4503;
const A_CONFIGURAR: u32 = 0x0508;
const A_ABRIR_CANAL: u32 = 0x4509;

const P_TURNO: u32 = 0x2001;
const P_DESALOJO: u32 = 0x2002;
const P_PRIORIDAD: u32 = 0x2003;
const PRIORIDAD_NORMAL: u32 = 2;
const TURNO_US: u32 = 1_000;
const DESALOJO_US: u32 = 640_000;

/// La versión con la que se escribió esto; una más vieja no habla igual.
const VERSION_MINIMA: (u32, u32, u32) = (70, 29, 2);

/// Un firmware y su copia en memoria de la gráfica.
pub struct Cargado {
    pub imagen: Imagen,
    pub b: Bufer,
}

impl Cargado {
    pub fn nuevo(mmio: &Mmio, gestor: &mut Gestor, imagen: Imagen) -> Result<Cargado, Fallo> {
        let b = imagen.subir(mmio, gestor)?;
        Ok(Cargado { imagen, b })
    }
}

/// Lo que el GuC cuenta sin que se le pregunte.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Aviso {
    /// El contexto ya está (o dejó de estar) en el reparto.
    Modo { contexto: u32, activo: bool },
    /// El GuC olvidó el contexto.
    Baja { contexto: u32 },
    /// Se colgó, y el GuC reinició su motor.
    Reiniciado { contexto: u32 },
    /// Tocó memoria que no tiene.
    SinMemoria { contexto: u32 },
    /// No pudo reiniciar un motor: hay que reiniciar el GT.
    MotorPerdido { clase: u32, instancia: u32, razon: u32 },
    /// El GuC mismo se cayó.
    Caido { accion: u32 },
}

pub struct Guc {
    medios: bool,
    chip: Chip,
    version: Version,
    /// Identificador y revisión PCI.
    aparato: (u16, u8),
    motores: Vec<Unidad>,
    ads: Ads,
    canal: Canal,
    registro: Bufer,
    pub frecuencia: Frecuencia,
    pub perfil: Perfil,
    vivo: bool,
    pub huc_listo: bool,
    avisos: VecDeque<Aviso>,
}

fn falla_de_arranque(estado: u32) -> Option<&'static str> {
    Some(match (estado >> 8 & 0xff, estado >> 1 & 0x7f) {
        (0x02 | 0x04, _) => "no es para este chip",
        (0x03, _) => "es una versión de prueba y el chip no",
        (0x07, _) => "falló al leer la configuración del chip",
        (0x08, _) => "no casa con el cargador del chip",
        (0x60, _) => "falló un trabajo interno",
        (0x70, _) => "se cayó al arrancar",
        (0x71 | 0x73, _) => "no aceptó sus datos de arranque",
        (0x72, _) => "encontró a medias la protección de contenido",
        (0x74, _) => "no aceptó la lista de registros",
        (0x75, _) => "no aceptó los arreglos",
        (0x76, _) => "no aceptó las funciones pedidas",
        (_, 0x13) => "está firmado con una clave que el chip no tiene",
        (_, 0x2b | 0x50) => "no pasó la comprobación de su firma",
        (_, 0x73..=0x75 | 0x77 | 0x79 | 0x7a | 0x7e) => "no pasó del cargador del chip",
        _ => return None,
    })
}

impl Guc {
    /// Reserva todo lo suyo. Hay que estar despierto.
    pub fn nuevo(gt: &Gt, gestor: &mut Gestor, chip: &Chip, version: Version, aparato: (u16, u8), firmware: &Imagen) -> Result<Guc, Fallo> {
        if firmware.version < VERSION_MINIMA {
            return Err(Fallo::no_soportado(&format!(
                "«{}» es la versión {}.{}.{} y hace falta al menos la 70.29.2",
                firmware.nombre, firmware.version.0, firmware.version.1, firmware.version.2
            )));
        }
        let mmio = gt.m;
        let motores = gt.motores(chip);
        let ads = Ads::nuevo(mmio, gestor, chip, &motores, firmware.privada)?;
        let canal = match Canal::nuevo(mmio, gestor) {
            Ok(c) => c,
            Err(f) => {
                ads.soltar(mmio, gestor);
                return Err(f);
            }
        };
        let resto = gestor.crear(mmio, REGISTRO, true).and_then(|r| match Frecuencia::nueva(mmio, gestor, gt, chip, version) {
            Ok(f) => Ok((r, f)),
            Err(f) => {
                gestor.soltar(mmio, r);
                Err(f)
            }
        });
        let (registro, frecuencia) = match resto {
            Ok(x) => x,
            Err(f) => {
                ads.soltar(mmio, gestor);
                canal.soltar(mmio, gestor);
                return Err(f);
            }
        };
        Ok(Guc {
            medios: gt.medios,
            chip: *chip,
            version,
            aparato,
            motores,
            ads,
            canal,
            registro,
            frecuencia,
            perfil: Perfil::Automatico,
            vivo: false,
            huc_listo: false,
            avisos: VecDeque::new(),
        })
    }

    pub fn gt<'a>(&self, m: &'a Mmio) -> Gt<'a> {
        match Gt::de_medios(m, &self.chip) {
            Some(g) if self.medios => g,
            _ => Gt::principal(m, &self.chip),
        }
    }

    pub fn vivo(&self) -> bool {
        self.vivo
    }

    /// Lo da por perdido: su GT se va a reiniciar.
    pub fn apagado(&mut self) {
        self.vivo = false;
        self.huc_listo = false;
        self.avisos.clear();
    }

    // --- Arranque -----------------------------------------------------------------------

    /// Lo carga y lo echa a andar, con el HuC si toca. Hay que estar despierto,
    /// con los motores ya preparados y nada en marcha. Lo que falle sin impedir
    /// usarlo vuelve en la lista.
    pub fn iniciar(&mut self, m: &Mmio, guc: &Cargado, huc: Option<&Cargado>, guardados: Vec<(Unidad, Vec<Guardado>)>) -> Result<Vec<Fallo>, Fallo> {
        let gt = self.gt(m);
        self.apagado();
        gt.escribir(GDRST, GDRST_GUC);
        gt.esperar("el reinicio del GuC", GDRST, GDRST_GUC, 0, 5_000)?;
        if gt.leer(ESTADO) & ESTADO_EN_REINICIO == 0 {
            return Err(Fallo::protocolo(format!("el GuC no quedó parado (estado {:#x})", gt.leer(ESTADO))));
        }
        uc::repartir(&gt, &self.chip, &guc.imagen, huc.map(|h| &h.imagen))?;
        if let Some(h) = huc {
            h.imagen.copiar_huc(&gt, &h.b)?;
        }
        let modo_ccs = guardados.iter().filter(|(u, _)| u.clase == Clase::Computo).count() > 1;
        self.ads.llenar(&gt, &self.chip, self.version, &guardados, modo_ccs)?;
        self.canal.vaciar();
        controlador::pci::dma::barrera();

        self.frecuencia.subir(&gt);
        self.parametros(&gt);
        // Las cachés del GuC y su reloj, los timbres y el temporizador.
        let mut control = 1 << 1 | 1 << 9 | 1 << 10 | 1 << 15;
        if self.chip.graficos >= 2000 {
            control |= cache::mocs_sin_cache(&self.chip) << 24;
        }
        gt.escribir(CONTROL, control);
        gt.escribir(GT_PM_CONFIG, 1);
        gt.cambiar(PMINTRMSK, 1 << 9, 0);
        // La firma mide más que sus registros: se le dice dónde está.
        gt.escribir(FIRMA, (guc.b.ggtt + u64::from(guc.imagen.firma())) as u32);
        guc.imagen.copiar_guc(&gt, &guc.b)?;
        self.esperar_arranque(&gt, &guc.imagen)?;
        self.abrir_canal(&gt)?;
        self.vivo = true;

        let mut pegas = Vec::new();
        match self.gobernar(&gt) {
            Ok(()) => self.cortes(&gt),
            Err(f) => pegas.push(f.en("la frecuencia y el reposo quedan sin gobernar")),
        }
        if let Some(h) = huc
            && let Err(f) = self.autenticar(&gt, h)
        {
            pegas.push(f.en("sin HuC"));
        }
        Ok(pegas)
    }

    fn parametros(&self, gt: &Gt) {
        let n = self.version.numero;
        let dg2 = self.chip.familia == Familia::Dg2;
        let registro = (self.registro.ggtt as u32 & 0xffff_f000) | 1 << 0 | 1 << 1 | 1 << 2 | 3 << 4 | 15 << 6;
        let hay_computo = self.motores.iter().any(|u| u.clase == Clase::Computo);
        let mut arreglos = 0;
        // 14014475959: no soltar el motor de cómputo a medias.
        if dg2 || !gt.medios && (1270..=1271).contains(&n) && self.version.paso < 4 {
            arreglos |= 1 << 17;
        }
        // Dibujo y cómputo a la vez comparten estado.
        if dg2 || !gt.medios && (1270..2000).contains(&n) && hay_computo {
            arreglos |= 1 << 11;
        }
        if dg2 {
            arreglos |= 1 << 14;
            // 22012727170: los DG2 pequeños.
            if Dg2::de(self.aparato.0) == Dg2::G11 {
                arreglos |= 1 << 15;
            }
        }
        // 14018913170
        if dg2 || !gt.medios && (1270..=1274).contains(&n) || gt.medios && n == 1300 {
            arreglos |= 1 << 22;
        }
        let funciones = 1 << 2 | 1 << 4;
        let sin_anotar = 1 << 6;
        let ads = (self.ads.b.ggtt as u32 >> 12) << 1;
        let aparato = u32::from(self.aparato.0) << 16 | u32::from(self.aparato.1);
        gt.escribir(PARAMETROS, 0);
        for i in 0..14u32 {
            let v = [registro, arreglos, funciones, sin_anotar, ads, aparato].get(i as usize).copied().unwrap_or(0);
            gt.escribir(PARAMETROS + 4 * (1 + i), v);
        }
    }

    fn esperar_arranque(&self, gt: &Gt, firmware: &Imagen) -> Result<(), Fallo> {
        let mut estado = 0;
        let acabo = espera::hasta(3_000_000, || {
            estado = gt.leer(ESTADO);
            estado >> 8 & 0xff == LISTO || falla_de_arranque(estado).is_some()
        });
        if estado >> 8 & 0xff == LISTO {
            return Ok(());
        }
        let que = match falla_de_arranque(estado) {
            Some(que) if acabo => que,
            _ => "no terminó de arrancar",
        };
        Err(Fallo::protocolo(format!("el GuC del {} «{}» {que} (estado {estado:#x})", gt.nombre(), firmware.nombre)))
    }

    /// Manda una orden por registros y espera la respuesta.
    fn por_registros(&self, gt: &Gt, orden: &[u32]) -> Result<u32, Fallo> {
        let buzon = if gt.medios { BUZON_MEDIOS } else { BUZON };
        let accion = orden.first().copied().unwrap_or(0);
        for _ in 0..3 {
            for (i, &p) in orden.iter().take(4).enumerate() {
                gt.escribir(buzon + 4 * i as u32, p);
            }
            gt.asentar(buzon + 12);
            ct::llamar(gt);
            let mut r = 0;
            espera::hasta(50_000, || {
                r = gt.leer(buzon);
                r & ct::DEL_GUC != 0
            });
            if r & ct::DEL_GUC != 0 && ct::tipo(r) == ct::OCUPADO {
                espera::hasta(2_000_000, || {
                    r = gt.leer(buzon);
                    ct::tipo(r) != ct::OCUPADO
                });
            }
            return match ct::tipo(r) {
                // No le llegó, o pide otra vez.
                _ if r == 0 => continue,
                _ if r & ct::DEL_GUC == 0 => Err(Fallo::plazo(&format!("la respuesta del GuC a {accion:#x} (buzón {r:#x})"))),
                ct::REINTENTAR => continue,
                ct::HECHO => Ok(r & 0xfff_ffff),
                ct::RECHAZO => Err(rechazo(accion, r)),
                _ => Err(Fallo::protocolo(format!("el GuC contestó {r:#x} a {accion:#x}"))),
            };
        }
        Err(Fallo::plazo(&format!("la respuesta del GuC a {accion:#x}")))
    }

    fn abrir_canal(&mut self, gt: &Gt) -> Result<(), Fallo> {
        // Claves: mensajes, descriptor y largo de cada anillo. La ida empieza
        // en 0x902 y la vuelta en 0x905 con su mismo orden.
        for (clave, s) in [(0x902, self.canal.ida()), (0x905, self.canal.vuelta())] {
            for (k, largo, v) in [(clave, 2, s.mensajes), (clave + 1, 2, s.descriptor), (clave + 2, 1, u64::from(s.largo))] {
                let tomadas = self.por_registros(gt, &[A_CONFIGURAR, k << 16 | largo, v as u32, (v >> 32) as u32])?;
                if tomadas != 1 {
                    return Err(Fallo::protocolo(format!("el GuC no conoce la clave {k:#x} de su canal")));
                }
            }
        }
        self.por_registros(gt, &[A_ABRIR_CANAL, 1]).map(|_| ())
    }

    // --- El canal -----------------------------------------------------------------------

    /// Lee un mensaje. Si es una respuesta, la devuelve; si es un aviso, lo
    /// guarda.
    fn uno(&mut self) -> Result<Option<(u16, u32)>, Fallo> {
        let Some(m) = self.canal.leer()? else {
            return Ok(None);
        };
        let p = |i: usize| m.palabras.get(i).copied().unwrap_or(0);
        if ct::tipo(p(0)) != ct::AVISO {
            return Ok(Some((m.numero, p(0))));
        }
        let accion = p(0) & 0xffff;
        self.avisos.extend(match accion {
            0x1002 => Some(Aviso::Modo { contexto: p(1), activo: p(2) != 0 }),
            0x4600 => Some(Aviso::Baja { contexto: p(1) }),
            0x1008 => Some(Aviso::Reiniciado { contexto: p(1) }),
            0x1009 => Some(Aviso::MotorPerdido { clase: p(1), instancia: p(2), razon: p(3) }),
            0x6000 => Some(Aviso::SinMemoria { contexto: p(1) }),
            0x8004 | 0x8005 => Some(Aviso::Caido { accion }),
            // Lo demás (registros copiados, estadísticas) no se usa.
            _ => None,
        });
        Ok(Some((0, 0)))
    }

    fn mandar(&mut self, m: &Mmio, tipo: u32, orden: &[u32]) -> Result<u16, Fallo> {
        if !self.vivo {
            return Err(Fallo::nuevo(Causa::Ausente, "el GuC no está en marcha"));
        }
        let gt = self.gt(m);
        self.canal.mandar(&gt, tipo, orden)
    }

    /// Manda una orden y espera su respuesta.
    fn pedir(&mut self, m: &Mmio, orden: &[u32], plazo_us: u64) -> Result<u32, Fallo> {
        let accion = orden.first().copied().unwrap_or(0);
        for _ in 0..3 {
            let numero = self.mandar(m, ct::PEDIDO, orden)?;
            let mut salida: Option<Result<u32, Fallo>> = None;
            espera::hasta(plazo_us, || {
                loop {
                    match self.uno() {
                        Ok(None) => return false,
                        Ok(Some((n, r))) if n == numero && r & ct::DEL_GUC != 0 && ct::tipo(r) != ct::OCUPADO => {
                            salida = Some(Ok(r));
                            return true;
                        }
                        Ok(Some(_)) => {}
                        Err(f) => {
                            salida = Some(Err(f));
                            return true;
                        }
                    }
                }
            });
            let r = salida.ok_or_else(|| Fallo::plazo(&format!("la respuesta del GuC a la acción {accion:#x}")))??;
            match ct::tipo(r) {
                ct::HECHO => return Ok(r & 0xfff_ffff),
                ct::REINTENTAR => espera::pausa_us(100),
                _ => return Err(rechazo(accion, r)),
            }
        }
        Err(Fallo::plazo(&format!("que el GuC aceptara la acción {accion:#x}")))
    }

    /// Lo que contó desde la última vez.
    pub fn atender(&mut self) -> Result<Vec<Aviso>, Fallo> {
        let mut rechazos = String::new();
        if self.vivo {
            // Con un tope, por si no para de hablar.
            for _ in 0..1024 {
                match self.uno()? {
                    None => break,
                    Some((_, r)) if r & ct::DEL_GUC != 0 && ct::tipo(r) == ct::RECHAZO => {
                        rechazos = format!("el GuC rechazó una orden con el código {:#x} ({:#x})", r & 0xffff, r >> 16 & 0xfff);
                    }
                    Some(_) => {}
                }
            }
        }
        if !rechazos.is_empty() {
            return Err(Fallo::protocolo(rechazos));
        }
        Ok(self.avisos.drain(..).collect())
    }

    /// Espera a que cuente `este`; lo demás que diga se queda guardado.
    fn esperar_aviso(&mut self, que: &str, este: Aviso, plazo_us: u64) -> Result<(), Fallo> {
        let mut roto = None;
        let mut llego = false;
        espera::hasta(plazo_us, || {
            loop {
                if let Some(i) = self.avisos.iter().position(|a| *a == este) {
                    self.avisos.remove(i);
                    llego = true;
                    return true;
                }
                match self.uno() {
                    Ok(None) => return false,
                    Ok(Some(_)) => {}
                    Err(f) => {
                        roto = Some(f);
                        return true;
                    }
                }
            }
        });
        match roto {
            Some(f) => Err(f),
            None if llego => Ok(()),
            None => Err(Fallo::plazo(que)),
        }
    }

    // --- Contextos ----------------------------------------------------------------------

    /// Le presenta un contexto y lo pone a repartir. Esto ya ejecuta lo que
    /// tenga en su anillo.
    pub fn registrar(&mut self, m: &Mmio, contexto: u32, u: &Unidad, (bajo, alto): (u32, u32)) -> Result<(), Fallo> {
        self.mandar(m, ct::PEDIDO_RAPIDO, &[A_REGISTRAR, 1, contexto, u.clase.guc(), 1 << u.logica, 0, 0, 0, 0, 0, bajo, alto])?;
        self.politicas(m, contexto, &[(P_PRIORIDAD, PRIORIDAD_NORMAL), (P_TURNO, TURNO_US), (P_DESALOJO, DESALOJO_US)])?;
        self.mandar(m, ct::PEDIDO_RAPIDO, &[A_MODO, contexto, 1]).map(|_| ())
    }

    fn politicas(&mut self, m: &Mmio, contexto: u32, valores: &[(u32, u32)]) -> Result<(), Fallo> {
        let mut orden = Vec::with_capacity(2 + 2 * valores.len());
        orden.extend_from_slice(&[A_POLITICAS, contexto]);
        orden.extend(valores.iter().flat_map(|&(clave, v)| [clave << 16 | 1, v]));
        self.mandar(m, ct::PEDIDO_RAPIDO, &orden).map(|_| ())
    }

    /// Le dice que un contexto que ya conoce tiene algo nuevo en su anillo.
    pub fn programar(&mut self, m: &Mmio, contexto: u32) -> Result<(), Fallo> {
        self.mandar(m, ct::PEDIDO_RAPIDO, &[A_PROGRAMAR, contexto]).map(|_| ())
    }

    /// Lo saca del reparto y hace que lo olvide. Si está ejecutando algo que no
    /// se deja quitar, el GuC reinicia su motor.
    pub fn quitar(&mut self, m: &Mmio, contexto: u32) -> Result<(), Fallo> {
        self.politicas(m, contexto, &[(P_TURNO, 1), (P_DESALOJO, 1)])?;
        self.mandar(m, ct::PEDIDO_RAPIDO, &[A_MODO, contexto, 0])?;
        self.esperar_aviso("que el GuC quitara un contexto", Aviso::Modo { contexto, activo: false }, 2_000_000)?;
        self.mandar(m, ct::PEDIDO_RAPIDO, &[A_DAR_DE_BAJA, contexto])?;
        self.esperar_aviso("que el GuC olvidara un contexto", Aviso::Baja { contexto }, 1_000_000)?;
        // Su número lo va a usar otro: lo que se contó de este ya no vale.
        self.avisos.retain(|a| {
            !matches!(a, Aviso::Modo { contexto: c, .. } | Aviso::Reiniciado { contexto: c } | Aviso::SinMemoria { contexto: c } if *c == contexto)
        });
        Ok(())
    }

    /// Con qué estado repone los contextos de una clase cuando los reinicia.
    pub fn dorado(&self, clase: Clase, estado: &[u32]) {
        self.ads.dorado(&self.chip, &self.motores, clase, estado);
    }

    // --- Frecuencia y reposo ------------------------------------------------------------

    fn gobernar(&mut self, gt: &Gt) -> Result<(), Fallo> {
        let m = gt.m;
        self.frecuencia.preparar();
        self.pedir(m, &[slpc::ACCION, slpc::EMPEZAR, self.frecuencia.b.ggtt as u32, 0], 100_000)?;
        espera::exigir("el gobierno de la frecuencia del GuC", 1_000_000, || self.frecuencia.corre())?;
        if self.chip.familia == Familia::PantherLake {
            for (clave, v) in slpc::SIN_DCC {
                self.ajustar(m, clave, v)?;
            }
        }
        self.fijar_perfil(m, self.perfil)?;
        self.ajustar(m, slpc::ESTRATEGIA, slpc::ESTRATEGIA_COMPUTO)?;
        self.pedir(m, &[slpc::ACCION_REPOSO, slpc::REPOSO_DEL_GUC], 100_000).map(|_| ())
    }

    /// Deja que cada bloque se apague por su cuenta cuando no trabaja.
    fn cortes(&self, gt: &Gt) {
        let mut v = u32::from(!gt.medios);
        for u in &self.motores {
            match u.clase {
                // 14020316580: en los GT de video 13.01, el 0 y el 2 no.
                Clase::Video if gt.medios && self.version.numero == 1301 && u.instancia % 2 == 0 => v |= 1 << 1,
                Clase::Video => v |= 1 << 1 | 3 << (3 + 2 * u.instancia),
                Clase::MejoraVideo => v |= 1 << 1,
                _ => {}
            }
        }
        gt.escribir(CORTES, v);
    }

    fn ajustar(&mut self, m: &Mmio, clave: u32, valor: u32) -> Result<(), Fallo> {
        self.pedir(m, &[slpc::ACCION, slpc::PONER, clave, valor], 100_000).map(|_| ())
    }

    pub fn fijar_perfil(&mut self, m: &Mmio, perfil: Perfil) -> Result<(), Fallo> {
        self.perfil = perfil;
        for (clave, v) in self.frecuencia.del_perfil(perfil) {
            self.ajustar(m, clave, v)?;
        }
        Ok(())
    }

    // --- HuC ----------------------------------------------------------------------------

    /// El GuC comprueba la firma del HuC, que ya está en la memoria protegida.
    fn autenticar(&mut self, gt: &Gt, huc: &Cargado) -> Result<(), Fallo> {
        let firma = (huc.b.ggtt + u64::from(huc.imagen.firma())) as u32;
        self.pedir(gt.m, &[A_AUTENTICAR_HUC, firma], 200_000)?;
        gt.esperar(&format!("que «{}» arrancara", huc.imagen.nombre), HUC_CARGADO, 1, 1, 100_000)?;
        self.huc_listo = true;
        Ok(())
    }

    // --- Vida ---------------------------------------------------------------------------

    /// Tras dormir, sus sitios en la GGTT. Luego hay que `iniciar`.
    pub fn reponer(&self, m: &Mmio, gestor: &mut Gestor) {
        self.ads.reponer(m, gestor);
        for b in [&self.canal.b, &self.registro, &self.frecuencia.b] {
            gestor.reponer(m, b);
        }
    }
}

fn rechazo(accion: u32, r: u32) -> Fallo {
    Fallo::nuevo(Causa::Rechazado, format!("el GuC rechazó la acción {accion:#x} con el código {:#x} ({:#x})", r & 0xffff, r >> 16 & 0xfff))
}
