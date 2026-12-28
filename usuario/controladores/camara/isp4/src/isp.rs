//! La conversación con el firmware del ISP4: órdenes y respuestas de 64 bytes en
//! anillos de la GTT, con sus punteros en registros del ISP.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{Ordering, fence};

use controlador::familias::camara::{Bufer, PuertaIsp};
use controlador::{Causa, Fallo, espera};

const CORRIENTE: u32 = 0x60000;
const REINICIO: u32 = 0x62000;
const CCPU: u32 = 0x62054;
const ESTADO: u32 = 0x62058;
const ANILLO_DIARIO: u32 = 0x62148;
const ANILLO_1: u32 = 0x62170;
/// Entre los registros de un anillo y los del siguiente.
const PASO_ANILLO: u32 = 0x14;
// Registros de un anillo, desde su primero.
const BASE_BAJA: u32 = 0x00;
const BASE_ALTA: u32 = 0x04;
const TAMANO: u32 = 0x08;
const LECTURA: u32 = 0x0c;
const ESCRITURA: u32 = 0x10;

const REINICIO_CCPU: u32 = 1;
const CCPU_DETENIDA: u32 = 0x0004_0000;
const CCPU_AVISA: u32 = 0xfe;

const MENSAJE: u32 = 64;
const LARGO_ANILLO: u32 = 40 * MENSAJE;
/// Los anillos se reparten 16 MiB en 24 trozos.
const ANILLOS: usize = 16 * 1024 * 1024;
const TROZO: usize = (ANILLOS - 1) / 24 & !63;
/// El anillo de órdenes del flujo y los dos de respuestas que se leen.
const ORDENES: u32 = 1;
pub const RESPUESTAS: [u32; 2] = [12, 9];
/// Cada anillo y el trozo de memoria que le toca.
const REPARTO: [(u32, usize); 8] =
    [(1, 0), (2, 1), (3, 2), (4, 3), (9, 8), (10, 9), (11, 10), (12, 11)];

const DIARIO: usize = 2 * 1024 * 1024;
const RESERVA: usize = 100 * 1024 * 1024;
pub const META: usize = 0x8000;
const METAS: usize = 8;

// Órdenes del flujo.
pub const CONFIGURAR: u32 = 0x0201_0001;
pub const FIJAR_SALIDA: u32 = 0x0201_0003;
pub const HABILITAR_SALIDA: u32 = 0x0201_0005;
pub const EMPEZAR: u32 = 0x0201_0007;
pub const PARAR: u32 = 0x0201_0008;
const DAR_BUFER: u32 = 0x0204_0001;

pub const ORDEN_HECHA: u32 = 0x0001_0001;
pub const CUADRO_HECHO: u32 = 0x0003_0001;

// Clases de búfer.
pub const DE_IMAGEN: u32 = 8;
const DE_METADATOS: u32 = 10;
const DE_RESERVA: u32 = 15;
/// Las direcciones son las de la GTT.
const ESPACIO_GPU: u32 = 4;

/// Memoria que ven el procesador y el ISP.
pub struct Mapeado {
    pub bufer: Arc<Bufer>,
    pub gpu: u64,
}

struct Memorias {
    anillos: Mapeado,
    diario: Mapeado,
    reserva: Mapeado,
    metas: Vec<Mapeado>,
}

pub struct Isp {
    /// `None` hasta que el servicio la da.
    puerta: Option<Box<dyn PuertaIsp + Send>>,
    memorias: Option<Memorias>,
    secuencia: u32,
}

/// Una respuesta del firmware: su clase y sus doce palabras.
pub struct Respuesta {
    pub clase: u32,
    pub datos: [u32; 12],
}

fn suma(bytes: &[u8]) -> u32 {
    let (palabras, _) = bytes.as_chunks::<4>();
    palabras.iter().fold(0u32, |s, p| s.wrapping_add(u32::from_le_bytes(*p)))
}

fn sin_puerta() -> Fallo {
    Fallo::nuevo(
        Causa::NoSoportado,
        "la cámara de este equipo pasa por el procesador de imagen de la gráfica AMD (ISP4), y el \
         servicio de video no lo ofrece: su controlador no lo maneja",
    )
}

impl Isp {
    pub fn nuevo() -> Isp {
        Isp { puerta: None, memorias: None, secuencia: 1 }
    }

    pub fn encendido(&self) -> bool {
        self.memorias.is_some()
    }

    pub fn tiene_puerta(&self) -> bool {
        self.puerta.is_some()
    }

    pub fn dar(&mut self, puerta: Box<dyn PuertaIsp + Send>) {
        self.puerta = Some(puerta);
    }

    fn puerta(&self) -> Result<&(dyn PuertaIsp + Send), Fallo> {
        self.puerta.as_deref().ok_or_else(sin_puerta)
    }

    fn leer(&self, registro: u32) -> Result<u32, Fallo> {
        self.puerta()?.leer(registro)
    }

    fn escribir(&self, registro: u32, valor: u32) -> Result<(), Fallo> {
        self.puerta()?.escribir(registro, valor)
    }

    fn cambiar(&self, registro: u32, mascara: u32, valor: u32) -> Result<(), Fallo> {
        let v = self.leer(registro)?;
        self.escribir(registro, v & !mascara | valor & mascara)
    }

    /// Los punteros de lectura y de escritura de un anillo, de una vez.
    fn punteros(&self, registros: u32) -> Result<(u32, u32), Fallo> {
        let mut v = [0; 2];
        self.puerta()?.leer_varios(&[registros + LECTURA, registros + ESCRITURA], &mut v)?;
        Ok((v[0], v[1]))
    }

    pub fn desmapear(&mut self, gpu: u64) {
        if let Some(p) = &mut self.puerta {
            p.desmapear(gpu);
        }
    }

    pub fn mapear(&mut self, bufer: Arc<Bufer>) -> Result<Mapeado, Fallo> {
        let gpu = self.puerta.as_mut().ok_or_else(sin_puerta)?.mapear(bufer.memoria(), bufer.largo())?;
        Ok(Mapeado { bufer, gpu })
    }

    fn pedir_memoria(&mut self, largo: usize) -> Result<Mapeado, Fallo> {
        let bufer = Bufer::nuevo(largo)?;
        self.mapear(bufer)
    }

    /// Los anillos, el diario, la memoria de trabajo y los metadatos. Si algo no
    /// entra, no queda nada mapeado.
    fn pedir_memorias(&mut self) -> Result<Memorias, Fallo> {
        let mut hechas = Vec::with_capacity(3 + METAS);
        for largo in [ANILLOS, DIARIO, RESERVA].into_iter().chain([META; METAS]) {
            match self.pedir_memoria(largo) {
                Ok(m) => hechas.push(m),
                Err(e) => {
                    for m in hechas {
                        self.desmapear(m.gpu);
                    }
                    return Err(e.en(&format!("los {largo} bytes de memoria del ISP")));
                }
            }
        }
        let mut hechas = hechas.into_iter();
        let (Some(anillos), Some(diario), Some(reserva)) = (hechas.next(), hechas.next(), hechas.next()) else {
            return Err(Fallo::protocolo("faltó memoria del ISP"));
        };
        Ok(Memorias { anillos, diario, reserva, metas: hechas.collect() })
    }

    fn parar_ccpu(&self) -> Result<(), Fallo> {
        self.cambiar(CCPU, CCPU_DETENIDA, CCPU_DETENIDA)?;
        espera::pausa_us(100);
        self.cambiar(REINICIO, REINICIO_CCPU, REINICIO_CCPU)
    }

    fn poner_anillo(&self, registros: u32, gpu: u64, largo: u32) -> Result<(), Fallo> {
        self.escribir(registros + LECTURA, 0)?;
        self.escribir(registros + ESCRITURA, 0)?;
        self.escribir(registros + BASE_BAJA, gpu as u32)?;
        self.escribir(registros + BASE_ALTA, (gpu >> 32) as u32)?;
        self.escribir(registros + TAMANO, largo)
    }

    /// Da corriente, prepara los anillos y arranca el firmware.
    pub fn encender(&mut self) -> Result<(), Fallo> {
        if self.encendido() {
            return Ok(());
        }
        self.puerta.as_mut().ok_or_else(sin_puerta)?.encender()?;
        let r = self.arrancar();
        if r.is_err() {
            self.apagar();
        }
        r
    }

    fn arrancar(&mut self) -> Result<(), Fallo> {
        self.escribir(CORRIENTE, 0x7ff)?;
        let memorias = self.pedir_memorias()?;
        let (anillos, diario) = (memorias.anillos.gpu, memorias.diario.gpu);
        // Desde aquí `apagar` la suelta.
        self.memorias = Some(memorias);
        self.parar_ccpu()?;
        for (anillo, trozo) in REPARTO {
            let gpu = anillos + (trozo * TROZO) as u64;
            self.poner_anillo(ANILLO_1 + (anillo - 1) * PASO_ANILLO, gpu, LARGO_ANILLO)?;
        }
        self.poner_anillo(ANILLO_DIARIO, diario, DIARIO as u32)?;
        self.escribir(ESTADO, 0)?;
        fence(Ordering::SeqCst);
        self.cambiar(REINICIO, REINICIO_CCPU, 0)?;
        espera::pausa_us(100);
        self.cambiar(CCPU, CCPU_DETENIDA, 0)?;
        let mut fallo = None;
        let avisa = espera::hasta(100_000, || match self.leer(ESTADO) {
            Ok(v) => v & CCPU_AVISA != 0,
            Err(f) => {
                fallo = Some(f);
                true
            }
        });
        if let Some(f) = fallo {
            return Err(f);
        }
        if !avisa {
            return Err(Fallo::protocolo(format!("el firmware del ISP no arrancó{}", self.ultimas_lineas())));
        }
        Ok(())
    }

    /// Para el firmware, quita la corriente y suelta la memoria. Devuelve lo que
    /// no se pudo.
    pub fn apagar(&mut self) -> Option<Fallo> {
        let mut fallo = self.parar_ccpu().err();
        if fallo.is_none() {
            fallo = self.escribir(REINICIO, 0).and_then(|()| self.escribir(CORRIENTE, 0)).err();
        }
        // Quien tiene la puerta detiene además el procesador al apagar.
        let apagado = self.puerta.as_mut().and_then(|p| p.apagar().err());
        if let Some(m) = self.memorias.take() {
            for m in [m.anillos, m.diario, m.reserva].into_iter().chain(m.metas) {
                self.desmapear(m.gpu);
            }
        }
        fallo.or(apagado)
    }

    /// Lo último que escribió el firmware en su diario, para los fallos.
    pub fn ultimas_lineas(&self) -> String {
        let Some(m) = &self.memorias else { return String::new() };
        let Ok(fin) = self.leer(ANILLO_DIARIO + ESCRITURA) else { return String::new() };
        let fin = fin as usize % DIARIO;
        let mut bytes = [0u8; 768];
        let desde = (fin + DIARIO - bytes.len()) % DIARIO;
        fence(Ordering::Acquire);
        let n = m.diario.bufer.leer(desde, &mut bytes[..(DIARIO - desde).min(768)]);
        m.diario.bufer.leer(0, &mut bytes[n..]);
        let texto: String = String::from_utf8_lossy(&bytes)
            .chars()
            .filter(|c| *c == '\n' || !c.is_control())
            .collect();
        if texto.trim().is_empty() { String::new() } else { format!("\nDiario del firmware:\n{}", texto.trim()) }
    }

    /// Manda una orden al flujo y da su número.
    pub fn orden(&mut self, clase: u32, datos: &[u32]) -> Result<u32, Fallo> {
        let registros = ANILLO_1 + (ORDENES - 1) * PASO_ANILLO;
        let mut punteros = Ok((0, 0));
        let libre = espera::hasta(330_000, || {
            punteros = self.punteros(registros);
            match punteros {
                Ok((l, e)) => {
                    let hueco = if e >= l { LARGO_ANILLO.saturating_sub(e - l) } else { l - e };
                    hueco > MENSAJE
                }
                Err(_) => true,
            }
        });
        let (_, escritura) = punteros?;
        let Some(m) = &self.memorias else { return Err(Fallo::protocolo("el ISP está apagado")) };
        if !libre {
            return Err(Fallo::plazo("un hueco en el anillo de órdenes del ISP"));
        }
        if escritura >= LARGO_ANILLO {
            return Err(Fallo::protocolo(format!("el anillo de órdenes del ISP apunta fuera ({escritura})")));
        }
        let secuencia = self.secuencia;
        self.secuencia = self.secuencia.wrapping_add(1);
        // Número, clase, doce palabras, flujo (el primero es el 0) y suma.
        let mut o = [0u8; MENSAJE as usize];
        o[0..4].copy_from_slice(&secuencia.to_le_bytes());
        o[4..8].copy_from_slice(&clase.to_le_bytes());
        for (destino, v) in o[8..56].chunks_exact_mut(4).zip(datos) {
            destino.copy_from_slice(&v.to_le_bytes());
        }
        let s = suma(&o[..60]);
        o[60..64].copy_from_slice(&s.to_le_bytes());
        let base = (ORDENES - 1) as usize * TROZO;
        let hasta_el_fin = ((LARGO_ANILLO - escritura) as usize).min(o.len());
        m.anillos.bufer.escribir(base + escritura as usize, &o[..hasta_el_fin]);
        m.anillos.bufer.escribir(base, &o[hasta_el_fin..]);
        fence(Ordering::SeqCst);
        self.escribir(registros + ESCRITURA, (escritura + MENSAJE) % LARGO_ANILLO)?;
        Ok(secuencia)
    }

    /// Entrega un búfer de una clase, con hasta dos planos (dirección y largo).
    pub fn dar_bufer(&mut self, clase: u32, planos: [(u64, u32); 2]) -> Result<(), Fallo> {
        let [(a, na), (b, nb)] = planos;
        let datos =
            [clase, 0, ESPACIO_GPU, a as u32, (a >> 32) as u32, na, b as u32, (b >> 32) as u32, nb, 0, 0, 0];
        self.orden(DAR_BUFER, &datos).map(|_| ())
    }

    /// Lo que va antes de configurar la salida.
    pub fn dar_reserva(&mut self) -> Result<(), Fallo> {
        let gpu = self.memorias.as_ref().map_or(0, |m| m.reserva.gpu);
        self.dar_bufer(DE_RESERVA, [(gpu, RESERVA as u32), (0, 0)])
    }

    pub fn dar_metadatos(&mut self) -> Result<(), Fallo> {
        let direcciones: Vec<u64> = self.memorias.as_ref().map_or_else(Vec::new, |m| m.metas.iter().map(|m| m.gpu).collect());
        for gpu in direcciones {
            self.dar_bufer(DE_METADATOS, [(gpu, META as u32), (0, 0)])?;
        }
        Ok(())
    }

    /// De los metadatos en `gpu`: si la salida va habilitada y en qué estado
    /// quedó el búfer. Los devuelve al firmware.
    pub fn leer_metadatos(&mut self, gpu: u64) -> Result<(bool, u32), Fallo> {
        let meta = self.memorias.as_ref().and_then(|m| m.metas.iter().find(|m| m.gpu == gpu));
        let Some(meta) = meta else {
            return Err(Fallo::protocolo(format!("el ISP nombra unos metadatos que no existen ({gpu:#x})")));
        };
        let mut b = [0u8; 8];
        fence(Ordering::Acquire);
        meta.bufer.leer(16, &mut b);
        let habilitada = u32::from_le_bytes([b[0], b[1], b[2], b[3]]) != 0;
        let estado = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
        self.dar_bufer(DE_METADATOS, [(gpu, META as u32), (0, 0)])?;
        Ok((habilitada, estado))
    }

    /// La siguiente respuesta de un anillo, si hay.
    pub fn respuesta(&mut self, anillo: u32) -> Result<Option<Respuesta>, Fallo> {
        let Some(m) = &self.memorias else { return Ok(None) };
        let registros = ANILLO_1 + (anillo - 1) * PASO_ANILLO;
        let (l, e) = self.punteros(registros)?;
        if l == e {
            return Ok(None);
        }
        let hay = if e > l { e - l } else { LARGO_ANILLO.saturating_sub(l).saturating_add(e) };
        if l >= LARGO_ANILLO || e >= LARGO_ANILLO || hay < MENSAJE {
            return Err(Fallo::protocolo(format!("el anillo de respuestas {anillo} del ISP está roto ({l}, {e})")));
        }
        let trozo = REPARTO.iter().find(|(a, _)| *a == anillo).map_or(0, |r| r.1);
        let base = trozo * TROZO;
        let mut r = [0u8; MENSAJE as usize];
        let hasta_el_fin = ((LARGO_ANILLO - l) as usize).min(r.len());
        fence(Ordering::Acquire);
        m.anillos.bufer.leer(base + l as usize, &mut r[..hasta_el_fin]);
        m.anillos.bufer.leer(base, &mut r[hasta_el_fin..]);
        self.escribir(registros + LECTURA, (l + MENSAJE) % LARGO_ANILLO)?;
        let (palabras, _) = r.as_chunks::<4>();
        let palabra = |n: usize| palabras.get(n).map_or(0, |p| u32::from_le_bytes(*p));
        if suma(&r[..60]) != palabra(15) {
            return Err(Fallo::protocolo("una respuesta del ISP llegó con la suma mal"));
        }
        let mut datos = [0u32; 12];
        for (n, d) in datos.iter_mut().enumerate() {
            *d = palabra(n + 2);
        }
        Ok(Some(Respuesta { clase: palabra(1), datos }))
    }

    /// Manda una orden y espera que el firmware la dé por hecha.
    pub fn orden_y_esperar(&mut self, clase: u32, datos: &[u32]) -> Result<(), Fallo> {
        let secuencia = self.orden(clase, datos)?;
        for _ in 0..500 {
            for anillo in RESPUESTAS {
                while let Some(r) = self.respuesta(anillo)? {
                    if r.clase == ORDEN_HECHA && r.datos[0] == secuencia {
                        return Ok(());
                    }
                }
            }
            espera::pausa_ms(1);
        }
        Err(Fallo::plazo("la respuesta del ISP a una orden"))
    }
}
