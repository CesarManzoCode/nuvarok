//! Las órdenes que arman una pantalla: el raster, la imagen, el puntero, la
//! tabla de color y la salida de cada cabeza, por EVO o por NVDisplay.
//!
//! EVO pone la imagen con el canal del núcleo (se aplica en el blanqueo que
//! viene); NVDisplay la pone en una ventana por cabeza. Métodos y campos:
//! I-091 (clases 917D, 917A, C37D, C37E, C37A).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::espera;
use controlador::pci::mmio::Registros;
use controlador::familias::video::Modo;

use crate::canal::{Anillo, Clase, Cursor, Generacion, Instancia, asa};
use crate::mem::{self, Vram};
use crate::motor::{self, Recursos};

/// El raster como lo cuenta el hardware: desde el primer punto del pulso.
#[derive(Clone, Copy, Debug, Default)]
pub struct Tiempos {
    pub h_total: u32,
    pub v_total: u32,
    pub h_sinc_fin: u32,
    pub v_sinc_fin: u32,
    pub h_blanco_fin: u32,
    pub v_blanco_fin: u32,
    pub h_blanco_inicio: u32,
    pub v_blanco_inicio: u32,
    /// El blanqueo del segundo campo (entrelazado); en progresivo, 1 y 0.
    pub v_blanco2_inicio: u32,
    pub v_blanco2_fin: u32,
    pub entrelazado: bool,
    /// Tamaño de la imagen: del cuadro completo.
    pub ancho: u32,
    pub alto: u32,
    pub reloj_khz: u32,
    pub h_negativo: bool,
    pub v_negativo: bool,
}

impl Tiempos {
    pub fn de(modo: &Modo) -> Result<Tiempos, Fallo> {
        let bien = modo.ancho > 0
            && modo.alto > 0
            && modo.reloj_khz > 0
            && modo.ancho <= modo.h_sinc_inicio
            && modo.h_sinc_inicio < modo.h_sinc_fin
            && modo.h_sinc_fin <= modo.h_total
            && modo.alto <= modo.v_sinc_inicio
            && modo.v_sinc_inicio < modo.v_sinc_fin
            && modo.v_sinc_fin <= modo.v_total
            && modo.h_total <= 0x7fff
            && modo.v_total <= 0x7fff;
        if !bien {
            return Err(Fallo::nuevo(controlador::Causa::Argumento, format!("el modo {modo:?} no tiene sentido")));
        }
        // Los campos verticales del hardware son de un campo; los del modo,
        // del cuadro completo. En entrelazado el raster tiene dos campos y
        // media línea más en cada uno.
        let veces = if modo.entrelazado { 2 } else { 1 };
        let (v_total, v_sinc_inicio, v_sinc_fin, v_activo) =
            (modo.v_total / veces, modo.v_sinc_inicio / veces, modo.v_sinc_fin / veces, modo.alto / veces);
        if v_sinc_fin <= v_sinc_inicio || v_total <= v_sinc_inicio || v_activo == 0 {
            return Err(Fallo::nuevo(controlador::Causa::Argumento, format!("el modo {modo:?} no tiene sentido")));
        }
        let h_blanco_fin = modo.h_total - modo.h_sinc_inicio - 1;
        let v_blanco_fin = v_total - v_sinc_inicio - 1;
        let (v_blanco2_inicio, v_blanco2_fin) = if modo.entrelazado {
            let fin = v_total + v_blanco_fin;
            (fin + v_activo, fin)
        } else {
            (1, 0)
        };
        Ok(Tiempos {
            h_total: modo.h_total,
            v_total: if modo.entrelazado { v_total * 2 + 1 } else { v_total },
            h_sinc_fin: modo.h_sinc_fin - modo.h_sinc_inicio - 1,
            v_sinc_fin: v_sinc_fin - v_sinc_inicio - 1,
            h_blanco_fin,
            v_blanco_fin,
            h_blanco_inicio: h_blanco_fin + modo.ancho,
            v_blanco_inicio: v_blanco_fin + v_activo,
            v_blanco2_inicio,
            v_blanco2_fin,
            entrelazado: modo.entrelazado,
            ancho: modo.ancho,
            alto: modo.alto,
            reloj_khz: modo.reloj_khz,
            h_negativo: !modo.h_positivo,
            v_negativo: !modo.v_positivo,
        })
    }
}

/// Cómo salen los píxeles de una cabeza.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Color {
    /// Bits por color en el cable.
    pub bits: u8,
    /// 0: RGB; si no, la matriz de YCbCr: 1 BT.601, 2 BT.709, 3 BT.2020 (esta
    /// solo en NVDisplay).
    pub ycc: u8,
    /// YCbCr 4:2:2 en vez de 4:4:4.
    pub medio: bool,
}

/// Una imagen lineal en la VRAM, con el código de formato de la pantalla.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Imagen {
    pub direccion: u64,
    pub ancho: u32,
    pub alto: u32,
    /// Bytes por línea, múltiplo de 256.
    pub paso: u32,
    pub formato: u32,
}

/// Los códigos de formato de las clases de pantalla.
pub mod formato {
    pub const R5G6B5: u32 = 0xe8;
    pub const A8R8G8B8: u32 = 0xcf;
    pub const A8B8G8R8: u32 = 0xd5;
    pub const A2R10G10B10: u32 = 0xdf;
    pub const A2B10G10R10: u32 = 0xd1;
}

/// Un plano superpuesto ya recortado a la pantalla.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capa {
    /// La superficie entera.
    pub imagen: Imagen,
    /// Dónde empieza lo que se muestra, en la superficie.
    pub origen: (u32, u32),
    /// Dónde va en la pantalla y cuánto mide (sin escalar).
    pub posicion: (u32, u32),
    pub tamano: (u32, u32),
    /// Opacidad del plano, y qué hace con el alfa de los píxeles: 0 nada, 1
    /// está premultiplicado, 2 es recto. Las dos cosas solo en NVDisplay.
    pub alfa: u8,
    pub mezcla: u8,
    /// Matriz de YCbCr (0: RGB; 1 BT.601, 2 BT.709, 3 BT.2020) y rango completo.
    pub ycc: u8,
    pub completo: bool,
}

/// Qué parte de la imagen principal se ve y dónde: recorte y escalado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Encaje {
    /// El primer punto que se ve, en la superficie.
    pub origen: (u32, u32),
    /// Cuánto se toma de la superficie.
    pub fuente: (u32, u32),
    /// Dónde va en la pantalla y cuánto mide.
    pub posicion: (u32, u32),
    pub tamano: (u32, u32),
}

impl Encaje {
    /// Si hace falta el escalador de la cabeza (no basta con mover el origen).
    pub fn usa_escalador(&self, t: &Tiempos) -> bool {
        self.posicion != (0, 0) || self.tamano != (t.ancho, t.alto) || self.fuente != self.tamano
    }
}

/// Una matriz de color como la piden las clases: tres filas de cuatro
/// coeficientes S3.16 en 19 bits; la cuarta columna es el término constante.
pub type MatrizColor = [u32; 12];

const IDENTIDAD: MatrizColor = [0x1_0000, 0, 0, 0, 0, 0x1_0000, 0, 0, 0, 0, 0x1_0000, 0];

/// Lo que se sabe de cada cabeza: sus búferes propios de color y puntero.
#[derive(Default)]
struct Cabeza {
    /// Dos tablas de color, que se turnan.
    tablas: [u64; 2],
    tabla: usize,
    /// Dos imágenes del puntero de 256×256, que se turnan.
    punteros: [u64; 2],
    puntero: usize,
    matriz: Option<MatrizColor>,
    /// Lo que quedó escrito en el hardware y hay que deshacer si ya no va.
    matriz_evo: bool,
    matriz_superpuesto: bool,
    encajada: bool,
    origen_movido: bool,
    /// Píxeles por línea que filtra el escalador con 2 tomas, leídos del chip.
    lineas_escalador: u32,
}

/// Entradas de la tabla de color más la que sirve para interpolar la última.
const ENTRADAS_TABLA: usize = 1025;
/// Lado mayor del puntero.
pub const PUNTERO_MAXIMO: u32 = 256;

/// Los canales abiertos sobre la pantalla y sus búferes.
pub struct Canales {
    pub generacion: Generacion,
    pub recursos: Recursos,
    instancia: Instancia,
    nucleo: Anillo,
    ventanas: Vec<Anillo>,
    pub cursores: Vec<Cursor>,
    /// El canal del plano superpuesto de cada cabeza (en NVDisplay, la segunda
    /// ventana) y el que lo coloca.
    superpuestos: Vec<Anillo>,
    posiciones_evo: Vec<Cursor>,
    posiciones_nvd: Vec<Anillo>,
    cabezas: Vec<Cabeza>,
    /// Palabra donde el canal del núcleo dice que terminó.
    aviso: u64,
    abiertos: bool,
}

impl Canales {
    /// Reserva la memoria; el hardware no se toca hasta `abrir`.
    pub fn nuevo(regs: &Registros, vram: &mut Vram, generacion: Generacion, recursos: Recursos) -> Result<Canales, Fallo> {
        let instancia = Instancia::nueva(regs, vram, generacion)?;
        let nucleo = Anillo::nuevo(regs, vram, generacion, Clase::Nucleo)?;
        let aviso = vram.reservar(0x1000, 0x1000)?;
        mem::rellenar(regs, aviso, 0x1000, 0);
        let cuantas = recursos.cabezas().map(|h| usize::from(h) + 1).max().unwrap_or(0);
        let mut ventanas = Vec::new();
        let mut cursores = Vec::new();
        let mut superpuestos = Vec::new();
        let mut posiciones_evo = Vec::new();
        let mut posiciones_nvd = Vec::new();
        let mut cabezas = Vec::new();
        for h in 0..cuantas as u8 {
            if generacion == Generacion::NvDisplay {
                ventanas.push(Anillo::nuevo(regs, vram, generacion, Clase::Ventana(h * 2))?);
                superpuestos.push(Anillo::nuevo(regs, vram, generacion, Clase::Ventana(h * 2 + 1))?);
                posiciones_nvd.push(Anillo::nuevo(regs, vram, generacion, Clase::Posicion(h * 2 + 1))?);
            } else {
                superpuestos.push(Anillo::nuevo(regs, vram, generacion, Clase::Superpuesto(h))?);
                posiciones_evo.push(Cursor::nuevo(generacion, Clase::PosicionSuperpuesto(h)));
            }
            cursores.push(Cursor::nuevo(generacion, Clase::Cursor(h)));
            let tabla = (ENTRADAS_TABLA as u64 * 8 + 0xfff) & !0xfff;
            let lado = u64::from(PUNTERO_MAXIMO);
            let puntero = lado * lado * 4;
            cabezas.push(Cabeza {
                tablas: [vram.reservar(tabla, 0x1000)?, vram.reservar(tabla, 0x1000)?],
                tabla: 0,
                punteros: [vram.reservar(puntero, 0x1000)?, vram.reservar(puntero, 0x1000)?],
                puntero: 0,
                matriz: None,
                matriz_evo: false,
                matriz_superpuesto: false,
                encajada: false,
                origen_movido: false,
                lineas_escalador: 0,
            });
        }
        Ok(Canales {
            generacion,
            recursos,
            instancia,
            nucleo,
            ventanas,
            cursores,
            superpuestos,
            posiciones_evo,
            posiciones_nvd,
            cabezas,
            aviso,
            abiertos: false,
        })
    }

    /// Después de que la VRAM perdió su contenido (suspender): vuelve a armar
    /// lo que la pantalla lee de ella. Los canales se abren de nuevo al usarlos.
    pub fn rehacer(&mut self, regs: &Registros) {
        self.instancia.reiniciar(regs);
        self.nucleo.reiniciar(regs);
        for v in self.ventanas.iter_mut().chain(&mut self.superpuestos).chain(&mut self.posiciones_nvd) {
            v.reiniciar(regs);
        }
        mem::rellenar(regs, self.aviso, 0x1000, 0);
        self.abiertos = false;
    }

    pub fn abiertos(&self) -> bool {
        self.abiertos
    }

    /// Toma la pantalla y abre los canales. No cambia lo que se ve.
    pub fn abrir(&mut self, regs: &Registros, vram_total: u64) -> Result<(), Fallo> {
        if self.abiertos {
            return Ok(());
        }
        motor::preparar(regs, self.generacion, &self.recursos, &self.instancia)?;
        // Los objetos que nombran los búferes, atados a cada canal.
        let avisos = self.instancia.objeto(regs, self.aviso, self.aviso + 0xfff, false)?;
        let imagen = self.instancia.objeto(regs, 0, vram_total - 1, true)?;
        let datos = self.instancia.objeto(regs, 0, vram_total - 1, false)?;
        self.instancia.atar(regs, Clase::Nucleo, asa::AVISOS, avisos)?;
        self.instancia.atar(regs, Clase::Nucleo, asa::DATOS, datos)?;
        self.instancia.atar(regs, Clase::Nucleo, asa::IMAGEN, imagen)?;
        for v in self.ventanas.iter().chain(&self.superpuestos) {
            self.instancia.atar(regs, v.clase, asa::IMAGEN, imagen)?;
        }
        mem::asentar(regs)?;
        self.nucleo.abrir(regs)?;
        for c in &mut self.cabezas {
            (c.matriz_evo, c.matriz_superpuesto, c.encajada, c.origen_movido) = (false, false, false, false);
        }
        let core = &mut self.nucleo;
        match self.generacion {
            Generacion::NvDisplay => {
                core.metodo(regs, 0x208, &[asa::AVISOS])?;
                for v in self.recursos.ventanas() {
                    let w = u32::from(v) * 0x80;
                    // Cada par de ventanas es de una cabeza.
                    core.metodo(regs, 0x1000 + w, &[u32::from(v >> 1)])?;
                    // RGB de 1 a 8 bytes y YUV 4:2:2; sin giro.
                    core.metodo(regs, 0x1004 + w, &[0x1f, 0])?;
                    // Hasta 0x7fff píxeles por línea, tabla de 1025, sin ampliar.
                    core.metodo(regs, 0x1010 + w, &[0x7fff | 2 << 16 | 1 << 20])?;
                }
                for v in &mut self.ventanas {
                    v.abrir(regs)?;
                }
            }
            _ => core.metodo(regs, 0x88, &[asa::AVISOS])?,
        }
        for c in &mut self.cursores {
            c.abrir(regs)?;
        }
        self.abiertos = true;
        Ok(())
    }

    /// Apaga los canales. La imagen que quedó sigue saliendo.
    pub fn cerrar(&mut self, regs: &Registros) -> Vec<Fallo> {
        let mut fallos = Vec::new();
        if !self.abiertos {
            return fallos;
        }
        for c in self.cursores.iter_mut().chain(&mut self.posiciones_evo) {
            if let Err(f) = c.cerrar(regs) {
                fallos.push(f);
            }
        }
        for v in self.ventanas.iter_mut().chain(&mut self.superpuestos).chain(&mut self.posiciones_nvd) {
            if let Err(f) = v.cerrar(regs) {
                fallos.push(f);
            }
        }
        if let Err(f) = self.nucleo.cerrar(regs) {
            fallos.push(f);
        }
        motor::callar(regs, self.generacion);
        self.abiertos = false;
        fallos
    }

    /// Los canales y sus punteros, para un fallo.
    pub fn describir(&self, regs: &Registros) -> String {
        let mut lineas = Vec::from([self.nucleo.describir(regs)]);
        let otros = self.ventanas.iter().chain(&self.superpuestos).chain(&self.posiciones_nvd);
        lineas.extend(otros.filter(|v| v.abierto()).map(|v| v.describir(regs)));
        lineas.join("; ")
    }

    // --- Lo que se programa por cabeza ---------------------------------------------------

    /// El raster, el reloj y cómo salen los píxeles de la cabeza `h`.
    pub fn modo(&mut self, regs: &Registros, h: u8, t: &Tiempos, color: Color) -> Result<(), Fallo> {
        let hz = t.reloj_khz.saturating_mul(1000);
        let raster = [
            t.h_total | t.v_total << 16,
            t.h_sinc_fin | t.v_sinc_fin << 16,
            t.h_blanco_fin | t.v_blanco_fin << 16,
            t.h_blanco_inicio | t.v_blanco_inicio << 16,
        ];
        let tamano = t.ancho | t.alto << 16;
        // El segundo blanqueo (`VERT_BLANK2`) y la estructura del cuadro.
        let blanco2 = t.v_blanco2_inicio | t.v_blanco2_fin << 16;
        let entrelazado = u32::from(t.entrelazado);
        let ycc = u32::from(color.ycc & 3);
        let medio = color.medio && ycc != 0;
        // En YCbCr, rango de vídeo (CTA); en 4:2:2, con filtro de croma.
        let video = u32::from(ycc != 0);
        let core = &mut self.nucleo;
        match self.generacion {
            Generacion::NvDisplay => {
                let base = u32::from(h) * 0x400;
                let profundidad = match (color.bits, medio) {
                    (10, true) => 2,
                    (_, true) => 0,
                    (6, false) => 1,
                    (10, false) => 5,
                    _ => 4,
                };
                let salida = u32::from(t.h_negativo) << 2 | u32::from(t.v_negativo) << 3 | profundidad << 4;
                // Saturación 1.0, rango completo.
                let procamp = 0x400 << 4 | ycc | u32::from(medio) << 3 | video << 28;
                core.metodo(regs, 0x2000 + base, &[procamp, salida])?;
                core.metodo(regs, 0x2008 + base, &[entrelazado, hz])?;
                core.metodo(regs, 0x2018 + base, &[0])?;
                core.metodo(regs, 0x2028 + base, &[hz])?;
                // Puntero de 256, tabla de 1025, ampliación permitida.
                core.metodo(regs, 0x2030 + base, &[4 | 2 << 4 | 1 << 8])?;
                core.metodo(regs, 0x204c + base, &[tamano])?;
                core.metodo(regs, 0x2048 + base, &[0])?;
                core.metodo(regs, 0x2058 + base, &[tamano])?;
                core.metodo(regs, 0x2064 + base, &raster)?;
                core.metodo(regs, 0x2074 + base, &[blanco2])?;
            }
            _ => {
                let base = u32::from(h) * 0x300;
                let profundidad = match (color.bits, medio) {
                    (10, true) => 3,
                    (_, true) => 1,
                    (6, false) => 2,
                    (10, false) => 6,
                    _ => 5,
                };
                let salida = u32::from(t.h_negativo) << 3 | u32::from(t.v_negativo) << 4 | profundidad << 6;
                core.metodo(regs, 0x404 + base, &[salida, 0x31ec_6000 | u32::from(h) << 25 | entrelazado])?;
                core.metodo(regs, 0x410 + base, &[0, raster[0], raster[1], raster[2], raster[3], blanco2])?;
                core.metodo(regs, 0x42c + base, &[0])?;
                // Reloj pedido, «a medida» (modo 2) y su tope.
                core.metodo(regs, 0x450 + base, &[hz, 2 << 20, hz])?;
                let procamp = 0x400 << 8 | ycc | u32::from(medio) << 2 | video << 5;
                core.metodo(regs, 0x494 + base, &[0, procamp])?;
                core.metodo(regs, 0x4a0 + base, &[0])?;
                core.metodo(regs, 0x4b0 + base, &[0])?;
                core.metodo(regs, 0x4b8 + base, &[tamano])?;
                core.metodo(regs, 0x4c0 + base, &[tamano, tamano, tamano])?;
                // Sin capa base ni superpuesta: la imagen la pone el núcleo.
                core.metodo(regs, 0x4d0 + base, &[0, 1 << 8])?;
            }
        }
        Ok(())
    }

    // --- Recorte, escalado y matriz -------------------------------------------------------

    /// El escalador de la cabeza `h`, después de `modo`. Sin encaje que lo use,
    /// deja la pantalla entera sin escalar.
    pub fn encaje(&mut self, regs: &Registros, h: u8, t: &Tiempos, encaje: Option<&Encaje>) -> Result<(), Fallo> {
        let generacion = self.generacion;
        let cabeza = self
            .cabezas
            .get_mut(usize::from(h))
            .ok_or_else(|| Fallo::protocolo(format!("no hay cabeza {h}")))?;
        let encaje = encaje.filter(|e| e.usa_escalador(t));
        if encaje.is_none() && !cabeza.encajada {
            return Ok(());
        }
        cabeza.encajada = encaje.is_some();
        let entero = Encaje { origen: (0, 0), fuente: (t.ancho, t.alto), posicion: (0, 0), tamano: (t.ancho, t.alto) };
        let e = encaje.copied().unwrap_or(entero);
        let fuente = e.fuente.0 | e.fuente.1 << 16;
        let salida = e.tamano.0 | e.tamano.1 << 16;
        // El desplazamiento es respecto de la zona centrada, con signo.
        let ajuste = |posicion: u32, total: u32, mide: u32| {
            (i64::from(posicion) - i64::from(total.saturating_sub(mide) / 2)) as u32 & 0xffff
        };
        let corrido =
            ajuste(e.posicion.0, t.ancho, e.tamano.0) | ajuste(e.posicion.1, t.alto, e.tamano.1) << 16;
        let escala = e.fuente != e.tamano;
        let core = &mut self.nucleo;
        match generacion {
            Generacion::NvDisplay => {
                let base = u32::from(h) * 0x400;
                let factor = |de: u32, a: u32| de.saturating_mul(1024).div_ceil(a.max(1)).clamp(1024, 0xffff);
                core.metodo(regs, 0x2014 + base, &[1 | 1 << 4])?;
                core.metodo(regs, 0x202c + base, &[factor(e.fuente.0, e.tamano.0) | factor(e.fuente.1, e.tamano.1) << 16])?;
                core.metodo(regs, 0x204c + base, &[fuente])?;
                core.metodo(regs, 0x2058 + base, &[salida])?;
                core.metodo(regs, 0x205c + base, &[corrido])
            }
            _ => {
                let base = u32::from(h) * 0x300;
                // Con escalado, 2 tomas en las dos direcciones; sin él, 1.
                core.metodo(regs, 0x494 + base, &[if escala { 1 | 1 << 3 } else { 0 }])?;
                core.metodo(regs, 0x4b8 + base, &[fuente])?;
                core.metodo(regs, 0x4bc + base, &[corrido])?;
                core.metodo(regs, 0x4c0 + base, &[salida, salida, salida])
            }
        }
    }

    /// Cuántos píxeles por línea filtra el escalador de la cabeza `h` con 2
    /// tomas. En EVO se le piden las capacidades al canal del núcleo (tiene que
    /// estar abierto); en NVDisplay están en los registros.
    pub fn lineas_escalador(&mut self, regs: &Registros, h: u8) -> Result<u32, Fallo> {
        let n = usize::from(h);
        let sin_cabeza = || Fallo::protocolo(format!("no hay cabeza {h}"));
        let sabido = self.cabezas.get(n).ok_or_else(sin_cabeza)?.lineas_escalador;
        if sabido != 0 {
            return Ok(sabido);
        }
        let lineas = match self.generacion {
            Generacion::NvDisplay => {
                let v = regs.leer32(0x64_003c + n * 32);
                if v == u32::MAX { 0 } else { (v >> 16).max(v & 0xffff) }
            }
            _ => {
                // La palabra 4 dice que terminó.
                mem::escribir32(regs, self.aviso + 16, 0);
                mem::asentar(regs)?;
                self.nucleo.metodo(regs, 0x84, &[0x8000_0000])?;
                self.nucleo.metodo(regs, 0x8c, &[0])?;
                self.nucleo.metodo(regs, 0x84, &[0])?;
                self.nucleo.lanzar(regs)?;
                let aviso = self.aviso;
                if !espera::hasta(2_000_000, || mem::leer32(regs, aviso + 16) & 1 != 0) {
                    return Err(Fallo::plazo(&format!(
                        "la pantalla no dio sus capacidades ({})",
                        self.describir(regs)
                    )));
                }
                // Las palabras 55, 63, 71 y 79: el máximo de 4:4:4 y 4:2:2.
                let v = mem::leer32(regs, aviso + (55 + 8 * n as u64) * 4);
                (v & 0x7fff).max((v >> 16) & 0x7fff)
            }
        };
        if lineas == 0 {
            return Err(Fallo::no_soportado("escalar en este chip: no dice cuánto filtra su escalador"));
        }
        self.cabezas.get_mut(n).ok_or_else(sin_cabeza)?.lineas_escalador = lineas;
        Ok(lineas)
    }

    /// La matriz de color de la cabeza `h`. En EVO entra con el próximo cambio
    /// del núcleo; la del plano principal de NVDisplay y la del superpuesto,
    /// al volver a ponerlos.
    pub fn matriz(&mut self, regs: &Registros, h: u8, matriz: Option<MatrizColor>) -> Result<(), Fallo> {
        let generacion = self.generacion;
        let cabeza = self
            .cabezas
            .get_mut(usize::from(h))
            .ok_or_else(|| Fallo::protocolo(format!("no hay cabeza {h}")))?;
        cabeza.matriz = matriz;
        if generacion == Generacion::NvDisplay || (matriz.is_none() && !cabeza.matriz_evo) {
            return Ok(());
        }
        cabeza.matriz_evo = matriz.is_some();
        self.nucleo.metodo(regs, 0x4f0 + u32::from(h) * 0x300, &matriz.unwrap_or(IDENTIDAD))
    }

    /// La imagen de la cabeza `h`, o ninguna. En NVDisplay va por su ventana y
    /// se aplica al llamar a `aplicar_ventana`. `encaje` dice desde dónde y
    /// cuánto se toma; el escalador lo pone `encaje`.
    pub fn imagen(
        &mut self,
        regs: &Registros,
        h: u8,
        imagen: Option<&Imagen>,
        encaje: Option<&Encaje>,
    ) -> Result<(), Fallo> {
        match self.generacion {
            Generacion::NvDisplay => {
                let v = self
                    .ventanas
                    .get_mut(usize::from(h))
                    .ok_or_else(|| Fallo::protocolo(format!("la cabeza {h} no tiene ventana")))?;
                let Some(i) = imagen else {
                    v.metodo(regs, 0x308, &[0])?;
                    return v.metodo(regs, 0x240, &[0]);
                };
                let tamano = i.ancho | i.alto << 16;
                // Un cuadro como mínimo, sin cortar.
                v.metodo(regs, 0x308, &[1])?;
                let matriz = self.cabezas.get(usize::from(h)).and_then(|c| c.matriz);
                let parametros = i.formato | u32::from(matriz.is_some()) << 17;
                // Lineal, con su paso en unidades de 64 bytes.
                v.metodo(regs, 0x224, &[tamano, 1 << 4, parametros, i.paso >> 6])?;
                v.metodo(regs, 0x240, &[asa::IMAGEN])?;
                v.metodo(regs, 0x260, &[(i.direccion >> 8) as u32])?;
                let origen = encaje.map_or(0, |e| e.origen.0 | e.origen.1 << 16);
                let visto = encaje.map_or(tamano, |e| e.fuente.0 | e.fuente.1 << 16);
                v.metodo(regs, 0x290, &[origen])?;
                v.metodo(regs, 0x298, &[visto])?;
                v.metodo(regs, 0x2a4, &[visto])?;
                if let Some(m) = &matriz {
                    v.metodo(regs, 0x2bc, m)?;
                }
                // Opaca, al fondo: origen × 1 y destino × 0.
                v.metodo(regs, 0x2ec, &[255 << 4, 0xff, 2 | 2 << 4 | 4 << 8 | 4 << 12])?;
                v.metodo(regs, 0x2f8, &[0xffff_0000; 4])
            }
            _ => {
                let base = u32::from(h) * 0x300;
                let core = &mut self.nucleo;
                let Some(i) = imagen else {
                    return core.metodo(regs, 0x474 + base, &[0]);
                };
                core.metodo(regs, 0x460 + base, &[(i.direccion >> 8) as u32])?;
                let lineal = (i.paso >> 8) << 8 | 1 << 24;
                core.metodo(regs, 0x468 + base, &[i.ancho | i.alto << 16, lineal, i.formato << 8, asa::IMAGEN])?;
                let origen = encaje.map_or(0, |e| e.origen.0 | e.origen.1 << 16);
                if let Some(c) = self.cabezas.get_mut(usize::from(h))
                    && (origen != 0 || c.origen_movido)
                {
                    c.origen_movido = origen != 0;
                    core.metodo(regs, 0x4b0 + base, &[origen])?;
                }
                Ok(())
            }
        }
    }

    /// La tabla de color de la cabeza `h`: 1025 entradas de 16 bits por color.
    pub fn tabla(&mut self, regs: &Registros, h: u8, curva: &dyn Fn(usize) -> [u16; 3]) -> Result<(), Fallo> {
        let cabeza = self
            .cabezas
            .get_mut(usize::from(h))
            .ok_or_else(|| Fallo::protocolo(format!("no hay cabeza {h}")))?;
        cabeza.tabla ^= 1;
        let donde = cabeza.tablas[cabeza.tabla];
        for i in 0..ENTRADAS_TABLA {
            // Valores de 14 bits corridos en 0x6000; la última repite.
            let [r, g, b] = curva(i.min(ENTRADAS_TABLA - 2)).map(|v| u32::from(v >> 2) + 0x6000);
            mem::escribir32(regs, donde + i as u64 * 8, r | g << 16);
            mem::escribir32(regs, donde + i as u64 * 8 + 4, b);
        }
        mem::asentar(regs)?;
        let core = &mut self.nucleo;
        match self.generacion {
            Generacion::NvDisplay => {
                let base = u32::from(h) * 0x400;
                // 1025 entradas, rango 0–1, interpolando.
                core.metodo(regs, 0x20a4 + base, &[2 | 1 << 8, (donde >> 8) as u32, asa::DATOS])
            }
            _ => {
                let base = u32::from(h) * 0x300;
                core.metodo(regs, 0x448 + base, &[0x8000_0000 | 4 << 24, (donde >> 8) as u32])?;
                core.metodo(regs, 0x45c + base, &[asa::DATOS])
            }
        }
    }

    /// Carga la imagen del puntero (ARGB premultiplicado, `lado` × `lado`) y lo
    /// enciende, o lo quita con `None`.
    pub fn puntero(
        &mut self,
        regs: &Registros,
        h: u8,
        imagen: Option<(u32, &dyn Fn(u32, u32) -> u32)>,
    ) -> Result<(), Fallo> {
        let cabeza = self
            .cabezas
            .get_mut(usize::from(h))
            .ok_or_else(|| Fallo::protocolo(format!("no hay cabeza {h}")))?;
        let Some((lado, pixel)) = imagen else {
            let core = &mut self.nucleo;
            return match self.generacion {
                Generacion::NvDisplay => {
                    let base = u32::from(h) * 0x400;
                    core.metodo(regs, 0x209c + base, &[0xcf])?;
                    core.metodo(regs, 0x2088 + base, &[0])
                }
                _ => {
                    let base = u32::from(h) * 0x300;
                    core.metodo(regs, 0x480 + base, &[1 << 24])?;
                    core.metodo(regs, 0x48c + base, &[0])
                }
            };
        };
        let codigo = match lado {
            32 => 0,
            64 => 1,
            128 => 2,
            256 => 3,
            _ => return Err(Fallo::no_soportado(&format!("un puntero de {lado} píxeles de lado"))),
        };
        cabeza.puntero ^= 1;
        let donde = cabeza.punteros[cabeza.puntero];
        for y in 0..lado {
            for x in 0..lado {
                mem::escribir32(regs, donde + u64::from(y * lado + x) * 4, pixel(x, y));
            }
        }
        mem::asentar(regs)?;
        let core = &mut self.nucleo;
        match self.generacion {
            Generacion::NvDisplay => {
                let base = u32::from(h) * 0x400;
                core.metodo(regs, 0x2088 + base, &[asa::DATOS])?;
                core.metodo(regs, 0x2090 + base, &[(donde >> 8) as u32])?;
                // Encendido, A8R8G8B8; mezcla premultiplicada.
                core.metodo(regs, 0x209c + base, &[0x8000_0000 | codigo << 8 | 0xcf, 0xff | 2 << 8 | 7 << 12])
            }
            _ => {
                let base = u32::from(h) * 0x300;
                let control = 0x8000_0000 | 1 << 24 | codigo << 26 | 1 << 28;
                core.metodo(regs, 0x480 + base, &[control, (donde >> 8) as u32])?;
                core.metodo(regs, 0x48c + base, &[asa::DATOS])
            }
        }
    }

    /// Qué cabezas alimentan el SOR `sor` y con qué protocolo.
    pub fn salida(&mut self, regs: &Registros, sor: u8, cabezas: u8, protocolo: u32) -> Result<(), Fallo> {
        let (base, cada) = match self.generacion {
            Generacion::NvDisplay => (0x300, 0x20),
            _ => (0x200, 0x20),
        };
        let control = if cabezas == 0 { 0 } else { u32::from(cabezas) | protocolo << 8 };
        self.nucleo.metodo(regs, base + u32::from(sor) * cada, &[control])
    }

    /// Qué cabezas alimentan el DAC `dac` (señal RGB). NVDisplay no tiene DAC.
    pub fn salida_analogica(&mut self, regs: &Registros, dac: u8, cabezas: u8) -> Result<(), Fallo> {
        if self.generacion == Generacion::NvDisplay {
            return Err(Fallo::no_soportado("una salida analógica en este chip"));
        }
        self.nucleo.metodo(regs, 0x180 + u32::from(dac) * 0x20, &[u32::from(cabezas)])
    }

    // --- El plano superpuesto -------------------------------------------------------------

    /// Si en la cabeza `h` se puede poner un plano superpuesto.
    pub fn admite_superpuesto(&self, h: u8) -> bool {
        match self.generacion {
            Generacion::NvDisplay => h < 4 && self.recursos.ventanas & (1 << (h * 2 + 1)) != 0,
            _ => usize::from(h) < self.superpuestos.len(),
        }
    }

    /// Reserva (o suelta) en la cabeza lo que pide el plano superpuesto de EVO;
    /// entra con el próximo `aplicar`. En NVDisplay no hace falta.
    pub fn reservar_superpuesto(&mut self, regs: &Registros, h: u8, si: bool) -> Result<(), Fallo> {
        if self.generacion == Generacion::NvDisplay {
            return Ok(());
        }
        // Utilizable, hasta 32 bits, sin tabla propia.
        self.nucleo.metodo(regs, 0x4d4 + u32::from(h) * 0x300, &[if si { 0x301 } else { 0x100 }])
    }

    /// Pone el plano superpuesto de la cabeza `h`, o lo quita. Entra en el
    /// blanqueo que viene.
    pub fn superpuesto(&mut self, regs: &Registros, h: u8, capa: Option<&Capa>) -> Result<(), Fallo> {
        let n = usize::from(h);
        let sin_canal = || Fallo::protocolo(format!("la cabeza {h} no tiene plano superpuesto"));
        let canal = self.superpuestos.get_mut(n).ok_or_else(sin_canal)?;
        if capa.is_none() && !canal.abierto() {
            return Ok(());
        }
        canal.abrir(regs)?;
        let mut sin_matriz = Cabeza::default();
        let cabeza = self.cabezas.get_mut(n).unwrap_or(&mut sin_matriz);
        match self.generacion {
            Generacion::NvDisplay => {
                let Some(c) = capa else {
                    canal.metodo(regs, 0x240, &[0])?;
                    canal.metodo(regs, 0x370, &[0, 0])?;
                    canal.metodo(regs, 0x200, &[1])?;
                    return canal.lanzar(regs);
                };
                let posicion = self.posiciones_nvd.get_mut(n).ok_or_else(sin_canal)?;
                posicion.abrir(regs)?;
                let i = &c.imagen;
                let tamano = c.tamano.0 | c.tamano.1 << 16;
                // En RGB el rango pasa tal cual; en YCbCr se dice cuál es.
                let rango = match (c.ycc, c.completo) {
                    (0, _) => 0,
                    (_, false) => 1,
                    (_, true) => 2,
                };
                // La matriz no va en los planos YCbCr: `vista` no los junta.
                let matriz = cabeza.matriz.filter(|_| c.ycc == 0);
                let parametros =
                    i.formato | u32::from(c.ycc) << 8 | rango << 12 | u32::from(matriz.is_some()) << 17;
                // Factores de mezcla del color: cuánto del plano y cuánto de
                // lo de abajo (K1 es la opacidad).
                let (de_este, de_abajo) = match c.mezcla {
                    1 => (2, 7),
                    2 => (5, 7),
                    _ => (2, 4),
                };
                let factores = de_este | de_este << 4 | de_abajo << 8 | de_abajo << 12;
                canal.metodo(regs, 0x308, &[1])?;
                canal.metodo(regs, 0x224, &[i.ancho | i.alto << 16, 1 << 4, parametros, i.paso >> 6])?;
                canal.metodo(regs, 0x240, &[asa::IMAGEN])?;
                canal.metodo(regs, 0x260, &[(i.direccion >> 8) as u32])?;
                canal.metodo(regs, 0x290, &[c.origen.0 | c.origen.1 << 16])?;
                canal.metodo(regs, 0x298, &[tamano])?;
                canal.metodo(regs, 0x2a4, &[tamano])?;
                if let Some(m) = &matriz {
                    canal.metodo(regs, 0x2bc, m)?;
                }
                // Profundidad 254: encima del primario (255).
                canal.metodo(regs, 0x2ec, &[254 << 4, u32::from(c.alfa), factores])?;
                canal.metodo(regs, 0x2f8, &[0xffff_0000; 4])?;
                // La posición y la imagen entran a la vez.
                posicion.metodo(regs, 0x208, &[c.posicion.0 | c.posicion.1 << 16])?;
                posicion.metodo(regs, 0x200, &[1 | 1 << 1])?;
                canal.metodo(regs, 0x370, &[0, 0])?;
                canal.metodo(regs, 0x200, &[1 | 1 << 12])?;
                canal.lanzar(regs)?;
                posicion.lanzar(regs)
            }
            _ => {
                let Some(c) = capa else {
                    canal.metodo(regs, 0xc0, &[0])?;
                    canal.metodo(regs, 0x80, &[0])?;
                    return canal.lanzar(regs);
                };
                let i = &c.imagen;
                canal.metodo(regs, 0x84, &[0])?;
                // Opaco: este plano no mezcla por alfa.
                canal.metodo(regs, 0x100, &[2])?;
                canal.metodo(regs, 0xc0, &[asa::IMAGEN])?;
                canal.metodo(regs, 0xe0, &[c.origen.0 | c.origen.1 << 16, c.tamano.0 | c.tamano.1 << 16, c.tamano.0])?;
                canal.metodo(regs, 0x400, &[(i.direccion >> 8) as u32])?;
                let lineal = (i.paso >> 8) << 8 | 1 << 24;
                canal.metodo(regs, 0x408, &[i.ancho | i.alto << 16, lineal, i.formato << 8 | u32::from(c.ycc)])?;
                let matriz = cabeza.matriz.filter(|_| c.ycc == 0);
                if matriz.is_some() || cabeza.matriz_superpuesto {
                    cabeza.matriz_superpuesto = matriz.is_some();
                    canal.metodo(regs, 0x140, &matriz.unwrap_or(IDENTIDAD))?;
                }
                canal.metodo(regs, 0x80, &[0])?;
                canal.lanzar(regs)?;
                let posicion = self.posiciones_evo.get_mut(n).ok_or_else(sin_canal)?;
                posicion.abrir(regs)?;
                posicion.mover(regs, c.posicion.0 as i32, c.posicion.1 as i32);
                Ok(())
            }
        }
    }

    // --- Aplicar --------------------------------------------------------------------------

    /// Aplica imagen, puntero y color sin esperar: entran en el blanqueo que
    /// viene. No sirve para cambios de modo.
    pub fn lanzar(&mut self, regs: &Registros, cabezas: u8) -> Result<(), Fallo> {
        if self.generacion == Generacion::NvDisplay {
            self.aplicar_ventanas(regs, cabezas, true)?;
            let mascara = (0..4u8).filter(|h| cabezas & (1 << h) != 0).fold(0u32, |m, h| m | 1 << (h * 2));
            self.nucleo.metodo(regs, 0x218, &[0, mascara])?;
            self.nucleo.metodo(regs, 0x200, &[1])?;
        } else {
            self.nucleo.metodo(regs, 0x80, &[0])?;
        }
        self.nucleo.lanzar(regs)
    }

    /// Aplica lo de las ventanas de `cabezas` en su blanqueo, sin esperar.
    pub fn aplicar_ventanas(&mut self, regs: &Registros, cabezas: u8, con_nucleo: bool) -> Result<(), Fallo> {
        if self.generacion != Generacion::NvDisplay {
            return Ok(());
        }
        for (h, v) in self.ventanas.iter_mut().enumerate() {
            if cabezas & (1 << h) == 0 {
                continue;
            }
            v.metodo(regs, 0x370, &[u32::from(con_nucleo), 0])?;
            v.metodo(regs, 0x200, &[1])?;
            v.lanzar(regs)?;
        }
        Ok(())
    }

    /// Lo que va al canal del núcleo se aplica y se espera. Mientras, `paso`
    /// atiende al supervisor. `cabezas` son las de las ventanas que entran a
    /// la vez.
    pub fn aplicar(
        &mut self,
        regs: &Registros,
        cabezas: u8,
        paso: &mut dyn FnMut(u32) -> Result<(), Fallo>,
    ) -> Result<(), Fallo> {
        mem::escribir32(regs, self.aviso, 0);
        mem::asentar(regs)?;
        let mascara_ventanas = (0..4u8).filter(|h| cabezas & (1 << h) != 0).fold(0u32, |m, h| m | 1 << (h * 2));
        match self.generacion {
            Generacion::NvDisplay => {
                self.aplicar_ventanas(regs, cabezas, true)?;
                let core = &mut self.nucleo;
                // Avisar al terminar (modo escritura, en el desplazamiento 0).
                core.metodo(regs, 0x20c, &[1 << 12])?;
                core.metodo(regs, 0x218, &[0, mascara_ventanas])?;
                core.metodo(regs, 0x200, &[1])?;
                core.metodo(regs, 0x20c, &[0])?;
            }
            _ => {
                let core = &mut self.nucleo;
                core.metodo(regs, 0x84, &[0x8000_0000])?;
                core.metodo(regs, 0x80, &[0])?;
                core.metodo(regs, 0x84, &[0])?;
            }
        }
        self.nucleo.lanzar(regs)?;
        let (mascara, esperado) = match self.generacion {
            Generacion::NvDisplay => (0xc000_0000, 0x8000_0000),
            _ => (0x0000_0001, 0x0000_0001),
        };
        let mut problema = None;
        let listo = espera::hasta(3_000_000, || {
            let pendiente = motor::supervisor(regs, self.generacion);
            if pendiente != 0 {
                if let Err(f) = paso(pendiente) {
                    problema.get_or_insert(f);
                }
                motor::seguir(regs, self.generacion, &self.recursos);
            }
            mem::leer32(regs, self.aviso) & mascara == esperado
        });
        let errores = motor::errores(regs, self.generacion);
        if let Some(f) = problema {
            return Err(f);
        }
        if !listo {
            return Err(Fallo::plazo(&format!(
                "la pantalla no terminó el cambio ({}){}",
                self.describir(regs),
                errores.iter().map(|e| format!("; {e}")).collect::<String>()
            )));
        }
        if !errores.is_empty() {
            return Err(Fallo::protocolo(format!("la pantalla rechazó el cambio: {}", errores.join("; "))));
        }
        Ok(())
    }
}
