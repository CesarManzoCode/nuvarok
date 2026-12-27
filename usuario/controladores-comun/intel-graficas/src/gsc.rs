//! El controlador de seguridad de una DG2 (GSC), por su puerto HECI. Aquí solo
//! hace una cosa: cargar y autenticar el HuC, que en esta gráfica nadie más
//! puede. Se habla por dos colas de palabras y un protocolo de enlace; quien
//! contesta es el firmware de la propia tarjeta. Datos: I-125.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use controlador::espera;
use controlador::fallo::{Causa, Fallo};
use controlador::pci::dma;

use crate::memoria::{Bufer, Gestor, PAGINA, Vista};
use crate::mmio::Mmio;

const HECI1: u32 = 0x37_3000;
const ESCRIBIR: u32 = 0x0;
const ANFITRION: u32 = 0x4;
const LEER: u32 = 0x8;
const FIRMWARE: u32 = 0xc;
const REPOSO: u32 = 0x800;
const MEMORIA: u32 = 0x100;
const MEMORIA_LIMITE: u32 = 0x108;
const MEMORIA_VALIDA: u32 = 1 << 31;
const ESTADO1: u32 = 0xc40;
const ESTADO5: u32 = 0xc68;
const ARRANQUE: u32 = 3;
const ARRANQUE_PROTEGIDO: u32 = 3;

// De los dos registros de control: el del anfitrión y el del firmware.
const REINICIO: u32 = 1 << 4;
const LISTO: u32 = 1 << 3;
const AVISAR: u32 = 1 << 2;
const INTERRUMPIO: u32 = 1 << 1 | 1 << 6;
const INTERRUMPIR: u32 = 1 << 0 | 1 << 5;

// Órdenes del protocolo de enlace. La respuesta lleva además el bit 7.
const E_EMPEZAR: u32 = 0x01;
const E_ADIOS_FIRMWARE: u32 = 0x03;
const E_LISTAR: u32 = 0x04;
const E_PROPIEDADES: u32 = 0x05;
const E_CONECTAR: u32 = 0x06;
const E_DESCONECTAR: u32 = 0x07;
const E_CREDITO: u32 = 0x08;
const E_NUEVO: u32 = 0x0f;
const E_CAPACIDADES: u32 = 0x13;
const RESPUESTA: u32 = 0x80;
/// La versión del protocolo: 2.2, la primera con mensajes en memoria.
const ENLACE: u32 = 2 << 16 | 2 << 24;
const SABE_MEMORIA: u32 = 1 << 1;

/// Quien recibe el aviso de que ya tiene memoria, y quien protege el contenido.
const SERVICIO: [u8; 16] = [0xfb, 0xc1, 0xe0, 0x46, 0x46, 0xa5, 0x4f, 0x41, 0x91, 0x70, 0xb7, 0xf4, 0x6d, 0x57, 0xb4, 0xad];
const PROTECCION: [u8; 16] = [0xf1, 0xfc, 0xf6, 0xfb, 0xcf, 0x96, 0x2e, 0x4e, 0xa6, 0xa6, 0x1b, 0xab, 0x8c, 0xbe, 0x36, 0xb1];
/// Con qué número se conecta este módulo.
const YO: u32 = 1;

const PROTOCOLO_43: u32 = 4 << 16 | 3;
const CARGAR_HUC: u32 = 0x3a;
const YA_ESTABA: u32 = 0x4013;

const HUC_CARGADO: u32 = 0xc1dc;
const GUC_CONTROL2: u32 = 0xc068;
const HUC_POR_GSC: u32 = 1 << 30;

/// La memoria con la que trabaja el GSC.
const DE_TRABAJO: u64 = 4 << 20;

/// Un mensaje recibido.
struct Mensaje {
    cabecera: u32,
    palabras: Vec<u32>,
}

impl Mensaje {
    fn del_enlace(&self) -> bool {
        self.cabecera & 0xffff == 0
    }

    fn p(&self, i: usize) -> u32 {
        self.palabras.get(i).copied().unwrap_or(0)
    }

    fn octeto(&self, i: usize) -> u8 {
        (self.p(i / 4) >> (8 * (i % 4))) as u8
    }
}

struct Enlace<'a> {
    m: &'a Mmio,
    /// El firmware dejó mandarle un mensaje.
    credito: bool,
}

impl Enlace<'_> {
    fn leer(&self, r: u32) -> u32 {
        self.m.leer(HECI1 + r)
    }

    fn escribir(&self, r: u32, v: u32) {
        self.m.escribir(HECI1 + r, v);
    }

    /// Cambia el control sin tocar los avisos pendientes, que se borran al
    /// escribirlos.
    fn control(&self, quitar: u32, poner: u32) {
        self.escribir(ANFITRION, self.leer(ANFITRION) & !(quitar | INTERRUMPIO | INTERRUMPIR) | poner);
    }

    fn listo(&self) -> bool {
        self.leer(FIRMWARE) & LISTO != 0
    }

    /// Reinicia el enlace y espera a que el firmware conteste.
    fn abrir(&mut self) -> Result<(), Fallo> {
        self.credito = false;
        // Si el firmware lo dejó en reposo, se le despierta.
        if self.leer(ESTADO1) >> 31 != 0 && self.leer(REPOSO) & 1 << 2 != 0 {
            self.escribir(REPOSO, self.leer(REPOSO) & !(1 << 2) | 1 << 1);
            espera::exigir("que el GSC despertara", 5_000_000, || self.leer(REPOSO) & 1 == 0)?;
        }
        if self.leer(ANFITRION) & REINICIO != 0 {
            self.control(REINICIO, 0);
        }
        let v = self.leer(ANFITRION) & !INTERRUMPIR;
        self.escribir(ANFITRION, v | REINICIO | AVISAR | INTERRUMPIO);
        self.m.asentar(HECI1 + ANFITRION);
        let listo = espera::hasta(2_000_000, || {
            let f = self.leer(FIRMWARE);
            if f & REINICIO != 0 {
                self.control(0, AVISAR);
            }
            f & LISTO != 0
        });
        if !listo {
            return Err(Fallo::plazo(&format!("que el GSC contestara (estado {:#x}, {:#x})", self.leer(ESTADO1), self.leer(ESTADO5))));
        }
        self.control(REINICIO, AVISAR);
        self.control(0, AVISAR | LISTO);
        Ok(())
    }

    /// Palabras puestas en una cola, según su registro de control.
    fn puestas(v: u32) -> u32 {
        (v >> 16 & 0xff).wrapping_sub(v >> 8 & 0xff) & 0xff
    }

    /// `marcas`: los bits altos de la cabecera. `largo`, en octetos.
    fn mandar(&self, firmware: u32, yo: u32, marcas: u32, largo: usize, palabras: &[u32]) -> Result<(), Fallo> {
        let pide = palabras.len() as u32 + 1;
        let cabe = espera::hasta(1_000_000, || {
            let v = self.leer(ANFITRION);
            (v >> 24).saturating_sub(Self::puestas(v)) >= pide
        });
        if !cabe {
            return Err(Fallo::plazo("sitio en la cola del GSC"));
        }
        self.escribir(ESCRIBIR, firmware | yo << 8 | (largo as u32) << 16 | 1 << 31 | marcas);
        for &p in palabras {
            self.escribir(ESCRIBIR, p);
        }
        self.control(0, AVISAR);
        if self.listo() { Ok(()) } else { Err(Fallo::protocolo("el GSC se reinició en medio de un mensaje")) }
    }

    fn mandar_enlace(&self, palabras: &[u32]) -> Result<(), Fallo> {
        self.mandar(0, 0, 0, palabras.len() * 4, palabras)
    }

    fn esperar_palabras(&self, cuantas: u32, plazo_us: u64) -> Result<(), Fallo> {
        let mut caido = false;
        let hay = espera::hasta(plazo_us, || {
            let f = self.leer(FIRMWARE);
            caido = f & LISTO == 0;
            caido || Self::puestas(f) >= cuantas
        });
        match (hay, caido) {
            (true, false) => Ok(()),
            (_, true) => Err(Fallo::nuevo(Causa::Ausente, "el GSC se reinició")),
            _ => Err(Fallo::plazo("un mensaje del GSC")),
        }
    }

    fn recibir(&self, plazo_us: u64) -> Result<Mensaje, Fallo> {
        self.esperar_palabras(1, plazo_us)?;
        let cabecera = self.leer(LEER);
        let cuantas = (cabecera >> 16 & 0x1ff).div_ceil(4);
        if cuantas > self.leer(FIRMWARE) >> 24 {
            return Err(Fallo::protocolo(format!("el GSC anuncia un mensaje de {cuantas} palabras, más que su cola")));
        }
        self.esperar_palabras(cuantas, 500_000)?;
        let palabras = (0..cuantas).map(|_| self.leer(LEER)).collect();
        self.control(0, AVISAR);
        Ok(Mensaje { cabecera, palabras })
    }

    /// Lee hasta que `es` acepte un mensaje. De paso atiende los del enlace.
    fn hasta_que(&mut self, que: &str, plazo_us: u64, es: impl Fn(&Mensaje, bool) -> bool) -> Result<Mensaje, Fallo> {
        // Con un tope: cada mensaje reinicia el plazo.
        for _ in 0..256 {
            let m = self.recibir(plazo_us).map_err(|f| f.en(que))?;
            if m.del_enlace() {
                match m.p(0) & 0xff {
                    E_CREDITO => self.credito = true,
                    E_NUEVO => self.mandar_enlace(&[(E_NUEVO | RESPUESTA) | m.p(0) & 0xff00])?,
                    E_ADIOS_FIRMWARE => return Err(Fallo::nuevo(Causa::Ausente, "el GSC cerró el enlace")),
                    _ => {}
                }
            }
            if es(&m, self.credito) {
                return Ok(m);
            }
        }
        Err(Fallo::protocolo(format!("el GSC habla sin contestar a {que}")))
    }

    fn pedir(&mut self, que: &str, orden: &[u32]) -> Result<Mensaje, Fallo> {
        self.mandar_enlace(orden)?;
        let espera = orden.first().copied().unwrap_or(0) & 0xff | RESPUESTA;
        self.hasta_que(que, 5_000_000, |m, _| m.del_enlace() && m.p(0) & 0xff == espera)
    }

    /// Se presenta y busca a `quien` entre los del firmware.
    fn buscar(&mut self, quien: &[u8; 16]) -> Result<Option<u32>, Fallo> {
        let v = self.pedir("la presentación", &[E_EMPEZAR | ENLACE])?;
        if v.octeto(1) == 0 && (v.octeto(3), v.octeto(2)) < (2, 2) {
            return Err(Fallo::no_soportado(&format!("el GSC habla la versión {}.{} de su enlace", v.octeto(3), v.octeto(2))));
        }
        let c = self.pedir("lo que sabe hacer", &[E_CAPACIDADES | SABE_MEMORIA << 8])?;
        if u32::from(c.octeto(1)) & SABE_MEMORIA == 0 {
            return Err(Fallo::no_soportado("un GSC sin mensajes en memoria"));
        }
        let lista = self.pedir("quiénes hay", &[E_LISTAR | 3 << 8])?;
        for n in (0..256u32).filter(|&n| lista.octeto(4 + n as usize / 8) >> (n % 8) & 1 != 0) {
            let d = self.pedir("quién es cada uno", &[E_PROPIEDADES | n << 8])?;
            if d.octeto(2) == 0 && quien.iter().enumerate().all(|(i, &b)| d.octeto(4 + i) == b) {
                return Ok(Some(n));
            }
        }
        Ok(None)
    }
}

/// Lo que hace falta para que el GSC cargue el HuC.
pub struct Gsc {
    pub nombre: String,
    trabajo: Bufer,
    huc: Bufer,
    orden: Bufer,
    vista: Vista,
}

fn en_memoria(b: &Bufer) -> Result<u64, Fallo> {
    b.paginas.first().copied().filter(|_| b.en_lmem).ok_or_else(|| Fallo::protocolo("lo del GSC no está en la memoria de la tarjeta"))
}

impl Gsc {
    pub fn nuevo(mmio: &Mmio, gestor: &mut Gestor, nombre: &str, huc: &[u8]) -> Result<Gsc, Fallo> {
        let trabajo = gestor.crear(mmio, DE_TRABAJO, true)?;
        let h = match gestor.crear(mmio, huc.len() as u64, true) {
            Ok(h) => h,
            Err(f) => {
                gestor.soltar(mmio, trabajo);
                return Err(f);
            }
        };
        let resto = Vista::nueva(&h.memoria, h.bytes).and_then(|v| {
            for (i, t) in huc.chunks(4).enumerate() {
                let mut p = [0u8; 4];
                p[..t.len()].copy_from_slice(t);
                v.escribir32(i * 4, u32::from_le_bytes(p));
            }
            let orden = gestor.crear(mmio, PAGINA, true)?;
            match Vista::nueva(&orden.memoria, PAGINA) {
                Ok(v) => Ok((orden, v)),
                Err(f) => {
                    gestor.soltar(mmio, orden);
                    Err(f)
                }
            }
        });
        match resto {
            Ok((orden, vista)) => Ok(Gsc { nombre: nombre.to_string(), trabajo, huc: h, orden, vista }),
            Err(f) => {
                gestor.soltar(mmio, trabajo);
                gestor.soltar(mmio, h);
                Err(f)
            }
        }
    }

    pub fn reponer(&self, mmio: &Mmio, gestor: &mut Gestor) {
        for b in [&self.trabajo, &self.huc, &self.orden] {
            gestor.reponer(mmio, b);
        }
    }

    /// Carga el HuC. Tarda: el GSC se reinicia por el camino si no arrancó en
    /// el modo que hace falta.
    pub fn cargar(&self, m: &Mmio) -> Result<(), Fallo> {
        let cargado = || m.despierto(|| Ok(m.leer(HUC_CARGADO) & 1 != 0));
        if cargado()? {
            return Ok(());
        }
        if m.despierto(|| Ok(m.leer(GUC_CONTROL2)))? & HUC_POR_GSC == 0 {
            return Err(Fallo::no_soportado("una DG2 que no carga el HuC por el GSC"));
        }
        let trabajo = en_memoria(&self.trabajo)?;
        let mut e = Enlace { m, credito: false };
        e.escribir(MEMORIA, trabajo as u32);
        e.escribir(MEMORIA + 4, (trabajo >> 32) as u32);
        e.escribir(MEMORIA_LIMITE, (DE_TRABAJO / PAGINA) as u32 | MEMORIA_VALIDA);
        e.abrir()?;
        if e.leer(ESTADO5) & ARRANQUE != ARRANQUE_PROTEGIDO {
            let quien = e.buscar(&SERVICIO)?.ok_or_else(|| Fallo::protocolo("al GSC le falta el servicio que recibe su memoria"))?;
            // Ya tienes memoria, y puedes pasar al modo protegido.
            e.mandar(quien, 0, 1 << 30, 8, &[0x30 | 1 << 8, 1])?;
            // Se reinicia solo.
            espera::hasta(2_000_000, || !e.listo());
            e.abrir()?;
            if !espera::hasta(2_000_000, || e.leer(ESTADO5) & ARRANQUE == ARRANQUE_PROTEGIDO) {
                return Err(Fallo::protocolo(format!("el GSC no pasó al modo protegido (estado {:#x})", e.leer(ESTADO5))));
            }
        }
        let quien = e.buscar(&PROTECCION)?.ok_or_else(|| Fallo::protocolo("al GSC le falta el servicio de protección de contenido"))?;
        let con = e.pedir("la conexión", &[E_CONECTAR | quien << 8 | YO << 16])?;
        if con.octeto(3) != 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("el GSC no aceptó la conexión (código {})", con.octeto(3))));
        }
        let salida = self.ordenar(&mut e, quien);
        // Se despide aunque haya fallado; si no contesta, da igual.
        let _ = e.pedir("la despedida", &[E_DESCONECTAR | quien << 8 | YO << 16]);
        let codigo = salida?;
        if codigo != 0 && codigo != YA_ESTABA {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("el GSC no cargó «{}» (código {codigo:#x})", self.nombre)));
        }
        if !espera::hasta(3_000_000, || cargado().unwrap_or(false)) {
            return Err(Fallo::plazo(&format!("que «{}» arrancara (código {codigo:#x})", self.nombre)));
        }
        Ok(())
    }

    /// Le pide que cargue el HuC, con la petición y la respuesta en memoria.
    fn ordenar(&self, e: &mut Enlace, quien: u32) -> Result<u32, Fallo> {
        let (orden, huc) = (en_memoria(&self.orden)?, en_memoria(&self.huc)?);
        // Puede contestar un mensaje, y hay que esperar a que deje mandar otro.
        e.mandar_enlace(&[E_CREDITO | quien << 8 | YO << 16, 0])?;
        if !e.credito {
            e.hasta_que("el permiso para mandar", 5_000_000, |_, credito| credito)?;
        }
        e.credito = false;
        let peticion = [PROTOCOLO_43, CARGAR_HUC, 0, 8, huc as u32, (huc >> 32) as u32];
        self.vista.poner_cero();
        for (i, p) in peticion.into_iter().enumerate() {
            self.vista.escribir32(i * 4, p);
        }
        dma::barrera();
        // Una cabecera añadida: dónde está la petición y dónde va la respuesta.
        const PALABRAS: u32 = 9;
        const EN_MEMORIA: u32 = 2;
        const DIRECCIONES_FISICAS: u32 = 3;
        let (bajo, alto) = (orden as u32, (orden >> 32) as u32);
        let palabras = [
            1 | PALABRAS << 8,
            EN_MEMORIA | PALABRAS << 8 | DIRECCIONES_FISICAS << 24,
            0,
            1 | 1 << 8,
            bajo,
            alto,
            peticion.len() as u32 * 4,
            bajo,
            alto,
            PAGINA as u32,
        ];
        e.mandar(quien, YO, 1 << 28, palabras.len() * 4, &palabras)?;
        let r = e.hasta_que("la carga del HuC", 5_000_000, |m, _| m.cabecera & 0xffff == quien | YO << 8)?;
        if r.cabecera >> 28 & 1 == 0 || r.p(1) & 0xff != EN_MEMORIA || r.p(2) != 0 {
            return Err(Fallo::protocolo(format!("el GSC contestó otra cosa: {:#x} {:x?}", r.cabecera, r.palabras)));
        }
        // Lo que escribió; con menos no hay respuesta que leer.
        if r.p(3) < 16 {
            return Err(Fallo::protocolo(format!("el GSC solo escribió {} bytes de respuesta", r.p(3))));
        }
        dma::recoger();
        Ok(self.vista.leer32(8))
    }
}
