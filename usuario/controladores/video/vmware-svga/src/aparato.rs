//! Los registros (puertos índice y dato en SVGA II; MMIO, un registro cada 4
//! bytes, en SVGA3), la memoria de video y el FIFO de SVGA II.
//!
//! Las imágenes del cliente van en memoria del sistema; mostrarlas es copiar lo
//! que cambió a la memoria de video. SVGA II se entera por el FIFO; SVGA3 (sin
//! FIFO; sus búferes de órdenes no están escritos) mira las escrituras
//! (`TRACES`).

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::buses::acpi::PuertosEs;
use controlador::familias::video::{Encendida, EstadoConector, Formato, Modo, Reanudacion};
use controlador::pci::{Registros, dma};
use controlador::{Causa, Con, Fallo, espera};
use video_marco::{Bloque, Chip, Imagen, Mapeada, Sombra, bytes_de, conector_virtual, de_sistema, encendida_virtual, modos_virtuales};

// Registros.
const ID: u32 = 0;
const HABILITAR: u32 = 1;
const ANCHO: u32 = 2;
const ALTO: u32 = 3;
const ANCHO_MAXIMO: u32 = 4;
const ALTO_MAXIMO: u32 = 5;
const BITS: u32 = 7;
const BYTES_POR_LINEA: u32 = 12;
const INICIO_IMAGEN: u32 = 14;
const TAMANO_VRAM: u32 = 15;
const CAPACIDADES: u32 = 17;
const CONFIG_HECHA: u32 = 20;
const SINCRONIZAR: u32 = 21;
const OCUPADO: u32 = 22;
const CURSOR_X: u32 = 25;
const CURSOR_Y: u32 = 26;
const CURSOR_VISIBLE: u32 = 27;
const MEM_REGS: u32 = 30;
const HUELLAS: u32 = 45;

const ID_2: u32 = 0x9000_0002;
const ID_3: u32 = 0x9000_0003;

const CAP_CURSOR_ALFA: u32 = 0x200;
const CAP_FIFO_AMPLIADO: u32 = 0x8000;

// FIFO: índices en palabras de 32 bits.
const FIFO_MIN: usize = 0;
const FIFO_MAX: usize = 1;
const FIFO_SIGUIENTE: usize = 2;
const FIFO_ALTO: usize = 3;
const FIFO_CAPACIDADES: usize = 4;
const FIFO_CURSOR_VISIBLE: usize = 9;
const FIFO_CURSOR_X: usize = 10;
const FIFO_CURSOR_Y: usize = 11;
const FIFO_CURSOR_CUENTA: usize = 12;
/// Cursor por el FIFO.
const FIFO_CAP_CURSOR_3: u32 = 1 << 4;

const CMD_ACTUALIZAR: u32 = 1;
const CMD_CURSOR_ALFA: u32 = 22;

const CURSOR_MAXIMO: u32 = 64;
const PLAZO_US: u64 = 1_000_000;

enum Acceso {
    /// Índice en el puerto 0 y dato en el 1, de 32 bits.
    Puertos(Box<dyn PuertosEs>),
    Mmio(Registros),
}

impl Acceso {
    fn leer(&self, r: u32) -> u32 {
        match self {
            Acceso::Puertos(p) => p.escribir32(0, r).and_then(|()| p.leer32(1)).unwrap_or(u32::MAX),
            Acceso::Mmio(m) => m.leer32(r as usize * 4),
        }
    }

    fn escribir(&self, r: u32, v: u32) {
        match self {
            // Los puertos ya están habilitados: no pueden fallar.
            Acceso::Puertos(p) => {
                let _ = p.escribir32(0, r).and_then(|()| p.escribir32(1, v));
            }
            Acceso::Mmio(m) => m.escribir32(r as usize * 4, v),
        }
    }
}

/// Lo que dejó el firmware.
#[derive(Clone, Copy)]
struct Antes {
    habilitado: u32,
    ancho: u32,
    alto: u32,
    bits: u32,
    huellas: u32,
    config: u32,
}

pub struct Svga {
    aparato: nv::Aparato,
    version: u32,
    acceso: Acceso,
    /// La memoria de video mapeada.
    video: Mapeada,
    fifo: Option<Registros>,
    capacidades: u32,
    antes: Antes,
    modo: Option<(u32, u32)>,
    /// Bytes por línea y comienzo de la imagen en el modo de ahora.
    linea: u32,
    inicio: u32,
    sombra: Sombra,
}

impl Svga {
    pub fn nuevo(aparato: nv::Aparato) -> Result<Svga, Fallo> {
        let (_, modelo, _) = video_marco::identidad_pci(&aparato)?;
        video_marco::habilitar_memoria(&aparato)?;
        let tres = modelo == super::SVGA3;
        let (acceso, bar_video, id) = if tres {
            (Acceso::Mmio(Registros::bar(&aparato, 0, 0x200)?), 2, ID_3)
        } else {
            (Acceso::Puertos(comun_buses::puertos::de_bar(&aparato, 0, 8)?), 1, ID_2)
        };
        acceso.escribir(ID, id);
        let visto = acceso.leer(ID);
        if visto != id {
            return Err(Fallo::nuevo(Causa::NoSoportado, format!("SVGA: se pidió la versión {:#010x} y quedó {:#010x}", id, visto)));
        }
        let (memoria, tamano) = aparato.bar(bar_video).con("AparatoBar de la memoria de video")?;
        let memoria = memoria.ok_or_else(|| Fallo::protocolo(format!("el BAR {} no es de memoria", bar_video)))?;
        let tamano = tamano.min(u64::from(acceso.leer(TAMANO_VRAM)));
        let video = Mapeada::nueva(&memoria, 0, usize::try_from(tamano & !0xfff).map_err(|_| Fallo::protocolo("memoria de video enorme"))?)?;
        let fifo = if tres { None } else { Some(Registros::bar(&aparato, 2, 0x4000)?) };
        let capacidades = acceso.leer(CAPACIDADES);
        let antes = Antes {
            habilitado: acceso.leer(HABILITAR),
            ancho: acceso.leer(ANCHO),
            alto: acceso.leer(ALTO),
            bits: acceso.leer(BITS),
            huellas: acceso.leer(HUELLAS),
            config: acceso.leer(CONFIG_HECHA),
        };
        let mut s = Svga {
            aparato,
            version: visto,
            acceso,
            video,
            fifo,
            capacidades,
            antes,
            modo: None,
            linea: 0,
            inicio: 0,
            sombra: Sombra::default(),
        };
        s.preparar_fifo()?;
        Ok(s)
    }

    fn fifo_leer(&self, i: usize) -> u32 {
        self.fifo.as_ref().map_or(0, |f| f.leer32(i * 4))
    }

    fn fifo_escribir(&self, i: usize, v: u32) {
        if let Some(f) = &self.fifo {
            f.escribir32(i * 4, v);
        }
    }

    /// Vacía el FIFO y lo da por configurado: el anfitrión empieza a leerlo.
    fn preparar_fifo(&mut self) -> Result<(), Fallo> {
        let Some(largo) = self.fifo.as_ref().map(Registros::largo) else { return Ok(()) };
        let registros = if self.capacidades & CAP_FIFO_AMPLIADO != 0 { self.acceso.leer(MEM_REGS) } else { 4 };
        let min = (u64::from(registros.max(4)) * 4).max(4096).next_multiple_of(4096);
        let max = largo as u64 & !3;
        if min + 0x1_0000 > max {
            return Err(Fallo::protocolo(format!("el FIFO de {:#x} bytes no alcanza para {} registros", largo, registros)));
        }
        self.acceso.escribir(CONFIG_HECHA, 0);
        self.fifo_escribir(FIFO_MIN, min as u32);
        self.fifo_escribir(FIFO_MAX, max as u32);
        dma::publicar();
        self.fifo_escribir(FIFO_SIGUIENTE, min as u32);
        self.fifo_escribir(FIFO_ALTO, min as u32);
        dma::barrera();
        self.acceso.escribir(CONFIG_HECHA, 1);
        Ok(())
    }

    /// Le pide al anfitrión que lea lo mandado y espera a que termine.
    fn sincronizar(&self) -> bool {
        self.acceso.escribir(SINCRONIZAR, 1);
        espera::hasta(PLAZO_US, || self.acceso.leer(OCUPADO) == 0)
    }

    /// Escribe una orden en el FIFO, palabra por palabra.
    fn mandar(&self, palabras: &[u32]) -> Result<(), Fallo> {
        let Some(fifo) = &self.fifo else { return Ok(()) };
        let (min, max) = (self.fifo_leer(FIFO_MIN), self.fifo_leer(FIFO_MAX));
        let mut siguiente = self.fifo_leer(FIFO_SIGUIENTE);
        let malo = |v: u32| v < min || v >= max || v % 4 != 0;
        if min >= max || max as usize > fifo.largo() || malo(siguiente) {
            return Err(Fallo::protocolo(format!("el FIFO quedó mal: {:#x}..{:#x}, siguiente {:#x}", min, max, siguiente)));
        }
        let bytes = (palabras.len() as u64) * 4;
        if bytes >= u64::from(max - min) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("una orden de {} bytes no cabe en el FIFO", bytes)));
        }
        let libres = || {
            let alto = self.fifo_leer(FIFO_ALTO);
            let l = if siguiente >= alto { (max - siguiente) + alto.saturating_sub(min) } else { alto - siguiente };
            u64::from(l)
        };
        if libres() <= bytes && (!self.sincronizar() || libres() <= bytes) {
            return Err(Fallo::plazo("el FIFO de SVGA no se vacía"));
        }
        for p in palabras {
            fifo.escribir32(siguiente as usize, *p);
            siguiente += 4;
            if siguiente >= max {
                siguiente = min;
            }
        }
        dma::publicar();
        self.fifo_escribir(FIFO_SIGUIENTE, siguiente);
        Ok(())
    }

    /// Copia a la memoria de video lo que cambió y lo avisa.
    fn copiar(&mut self, imagen: &Imagen) -> Result<(), Fallo> {
        let Some((ancho, alto)) = self.modo else { return Ok(()) };
        let (inicio, linea, video) = (self.inicio as usize, self.linea as usize, &self.video);
        let cambio = self.sombra.cambios(imagen, ancho, alto, |y, puntos| video.escribir(inicio + y as usize * linea, bytes_de(puntos)));
        match cambio {
            Some(c) if self.fifo.is_some() => {
                self.mandar(&[CMD_ACTUALIZAR, c.x, c.y, c.ancho, c.alto])?;
                self.acceso.escribir(SINCRONIZAR, 1);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn mover(&self, x: i32, y: i32, visible: bool) {
        // Las coordenadas van sin signo: lo que se sale se arrima al borde.
        let (x, y) = (x.max(0) as u32, y.max(0) as u32);
        if self.fifo.is_some() && self.fifo_leer(FIFO_CAPACIDADES) & FIFO_CAP_CURSOR_3 != 0 {
            self.fifo_escribir(FIFO_CURSOR_VISIBLE, u32::from(visible));
            self.fifo_escribir(FIFO_CURSOR_X, x);
            self.fifo_escribir(FIFO_CURSOR_Y, y);
            dma::publicar();
            self.fifo_escribir(FIFO_CURSOR_CUENTA, self.fifo_leer(FIFO_CURSOR_CUENTA).wrapping_add(1));
        } else {
            self.acceso.escribir(CURSOR_X, x);
            self.acceso.escribir(CURSOR_Y, y);
            self.acceso.escribir(CURSOR_VISIBLE, u32::from(visible));
        }
    }

    fn con_cursor(&self) -> bool {
        self.fifo.is_some() && self.capacidades & CAP_CURSOR_ALFA != 0
    }

    fn exigir(conector: u32) -> Result<(), Fallo> {
        if conector == 0 { Ok(()) } else { Err(Fallo::nuevo(Causa::Argumento, format!("no hay un conector {}", conector))) }
    }

    fn maximo(&self) -> (u32, u32) {
        (self.acceso.leer(ANCHO_MAXIMO), self.acceso.leer(ALTO_MAXIMO))
    }
}

impl Chip for Svga {
    fn nombre(&self) -> String {
        String::from(if self.version == ID_3 { "VMware SVGA3" } else { "VMware SVGA II" })
    }

    fn describir(&self, texto: &mut String) {
        texto.push_str(&format!(
            "capacidades {:#010x}; {} bytes de video; modo {:?}; {}\n",
            self.capacidades,
            self.video.largo(),
            self.modo,
            if self.fifo.is_some() { "FIFO" } else { "sin FIFO (se miran las escrituras)" }
        ));
    }

    fn cursor_maximo(&self) -> Option<(u32, u32)> {
        self.con_cursor().then_some((CURSOR_MAXIMO, CURSOR_MAXIMO))
    }

    fn memoria_propia(&self) -> bool {
        false
    }

    fn reservar(&mut self, _forma: Option<(u32, u32, u32, Formato)>, bytes: u64) -> Result<Bloque, Fallo> {
        de_sistema(bytes)
    }

    fn soltar(&mut self, _bloque: &Bloque) {}

    fn conectores(&mut self) -> Result<Vec<EstadoConector>, Fallo> {
        Ok(alloc::vec![conector_virtual(0, true)])
    }

    fn modos(&mut self, conector: u32) -> Result<Option<Vec<Modo>>, Fallo> {
        Svga::exigir(conector)?;
        let preferido = (self.antes.habilitado & 1 != 0).then_some((self.antes.ancho, self.antes.alto));
        Ok(Some(modos_virtuales(self.maximo(), self.video.largo() as u64, preferido)))
    }

    fn firmware(&self) -> Vec<Encendida> {
        if self.antes.habilitado & 1 == 0 {
            return Vec::new();
        }
        alloc::vec![encendida_virtual(0, self.antes.ancho, self.antes.alto)]
    }

    fn comprobar(&self, conector: u32, modo: &Modo, _imagen: &Imagen) -> Result<(), Fallo> {
        Svga::exigir(conector)?;
        let (w, h) = self.maximo();
        if modo.ancho == 0 || modo.alto == 0 || modo.ancho > w || modo.alto > h {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{}×{}: la gráfica llega a {}×{}", modo.ancho, modo.alto, w, h)));
        }
        if u64::from(modo.ancho) * u64::from(modo.alto) * 4 > self.video.largo() as u64 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{}×{} no cabe en la memoria de video", modo.ancho, modo.alto)));
        }
        Ok(())
    }

    fn encender(&mut self, conector: u32, modo: &Modo, imagen: &Imagen) -> Result<(), Fallo> {
        self.comprobar(conector, modo, imagen)?;
        self.acceso.escribir(HABILITAR, 0);
        self.acceso.escribir(ANCHO, modo.ancho);
        self.acceso.escribir(ALTO, modo.alto);
        self.acceso.escribir(BITS, 32);
        self.acceso.escribir(HABILITAR, 1);
        self.acceso.escribir(HUELLAS, u32::from(self.fifo.is_none()));
        self.linea = self.acceso.leer(BYTES_POR_LINEA);
        self.inicio = self.acceso.leer(INICIO_IMAGEN);
        let fin = u64::from(self.inicio) + u64::from(self.linea) * u64::from(modo.alto);
        if self.linea < modo.ancho * 4 || fin > self.video.largo() as u64 {
            return Err(Fallo::protocolo(format!(
                "{}×{}: la gráfica dice {} bytes por línea desde {:#x}",
                modo.ancho, modo.alto, self.linea, self.inicio
            )));
        }
        self.modo = Some((modo.ancho, modo.alto));
        self.sombra.olvidar();
        self.copiar(imagen)
    }

    fn mostrar(&mut self, conector: u32, imagen: &Imagen) -> Result<(), Fallo> {
        Svga::exigir(conector)?;
        self.copiar(imagen)
    }

    fn apagar(&mut self, conector: u32) -> Result<(), Fallo> {
        Svga::exigir(conector)?;
        self.acceso.escribir(HABILITAR, 0);
        self.modo = None;
        Ok(())
    }

    fn cursor(&mut self, conector: u32, forma: Option<(&Imagen, (u32, u32))>) -> Result<(), Fallo> {
        Svga::exigir(conector)?;
        if !self.con_cursor() {
            return Err(Fallo::no_soportado("el puntero de esta SVGA"));
        }
        let Some((i, punta)) = forma else {
            self.mover(0, 0, false);
            return Ok(());
        };
        let mut orden = alloc::vec![CMD_CURSOR_ALFA, 0, punta.0, punta.1, i.ancho, i.alto];
        for y in 0..i.alto {
            let origen = (i.cpu + y as usize * i.paso as usize) as *const u32;
            // SEGURIDAD: la línea cae dentro del búfer mapeado.
            orden.extend((0..i.ancho as usize).map(|x| unsafe { origen.add(x).read_volatile() }));
        }
        self.mandar(&orden)?;
        self.acceso.escribir(SINCRONIZAR, 1);
        Ok(())
    }

    fn mover_cursor(&mut self, conector: u32, x: i32, y: i32) -> Result<(), Fallo> {
        Svga::exigir(conector)?;
        if !self.con_cursor() {
            return Err(Fallo::no_soportado("el puntero de esta SVGA"));
        }
        self.mover(x, y, true);
        Ok(())
    }

    fn necesita_repaso(&self) -> bool {
        true
    }

    fn repasar(&mut self, _conector: u32, imagen: &Imagen) -> Result<(), Fallo> {
        self.copiar(imagen)
    }

    fn restaurar(&mut self) -> Vec<Fallo> {
        let a = self.antes;
        self.modo = None;
        self.acceso.escribir(HABILITAR, 0);
        self.acceso.escribir(ANCHO, a.ancho);
        self.acceso.escribir(ALTO, a.alto);
        self.acceso.escribir(BITS, a.bits);
        self.acceso.escribir(CONFIG_HECHA, a.config);
        self.acceso.escribir(HABILITAR, a.habilitado);
        self.acceso.escribir(HUELLAS, a.huellas);
        // El anfitrión vuelve a dibujar lo que el núcleo escribe.
        if a.config == 0 {
            return Vec::new();
        }
        self.preparar_fifo().err().into_iter().collect()
    }

    fn ausente(&self) -> bool {
        self.acceso.leer(ID) == u32::MAX
    }

    fn suspender(&mut self) -> Vec<String> {
        if self.fifo.is_some() && !self.sincronizar() {
            return alloc::vec![String::from("FALLO el FIFO de SVGA no terminó antes de dormir")];
        }
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        video_marco::habilitar_memoria(&self.aparato)?;
        self.acceso.escribir(ID, self.version);
        let visto = self.acceso.leer(ID);
        if visto != self.version {
            return Err(Fallo::protocolo(format!("tras despertar, la versión es {:#010x}", visto)));
        }
        self.preparar_fifo()?;
        self.modo = None;
        self.sombra.olvidar();
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("la SVGA se volverá a programar")] })
    }
}
