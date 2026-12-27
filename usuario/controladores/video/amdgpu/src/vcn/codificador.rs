//! Una sesión de codificación H.264 o H.265: sus búferes, la cuenta de sus
//! cuadros y lo que sale de cada uno. El motor escribe la rebanada; las
//! cabeceras de secuencia las antepone este módulo a los cuadros con los que se
//! puede empezar a leer.

use alloc::format;
use alloc::vec::Vec;

use controlador::familias::video::Codificado;
use video_flujo::escritura::{self, Forma};

use super::codificacion::{self, Ajustes, Control, Cuadro, Memoria, RESPUESTA};
use super::generacion::Generacion;
use crate::base::memoria::{BuferVideo, Memorias};
use crate::gpu::registros::{invalidar_hdp, limpiar, sacar32};
use crate::interfaz::{Bufer, Falla, R, Registros};

/// Lo que el firmware guarda de la sesión.
const DEL_FIRMWARE: usize = 128 << 10;
/// Lo que ocupa un búfer de órdenes, como mucho.
pub const ORDENES: usize = 8192;
pub const ANCHO_MAXIMO: u32 = 4096;
pub const ALTO_MAXIMO: u32 = 2304;

/// Lo que se pide al abrir.
pub struct Pedido {
    pub h265: bool,
    pub ancho: u32,
    pub alto: u32,
    pub diez: bool,
    pub control: Control,
}

/// El cuadro que se va a leer: luz y color lineales, con el mismo paso.
pub struct Origen {
    pub luz: u64,
    pub color: u64,
    /// En muestras.
    pub paso: u32,
}

/// Una sesión de codificar, del motor que sea: lo que necesita quien la lleva.
pub trait Sesion {
    fn cliente(&self) -> u32;
    /// Ancho, alto y si es de 10 bits.
    fn forma(&self) -> (u32, u32, bool);
    /// El firmware tiene la sesión: se pierde si el motor se reinicia.
    fn abierta(&self) -> bool;
    fn dar_por_abierta(&mut self);
    /// El motor perdió la sesión: hay que abrirla otra vez y empezar con clave.
    fn olvidar(&mut self);
    /// Donde van sus órdenes.
    fn ordenes(&self) -> &BuferVideo;
    /// Las órdenes que abren la sesión en el firmware.
    fn inicio(&mut self) -> Vec<u32>;
    /// Las órdenes de un cuadro. `clave` pide poder empezar a leer desde él.
    fn cuadro(&mut self, origen: &Origen, clave: bool) -> Vec<u32>;
    /// Lo que dejó el cuadro que terminó.
    fn recoger(&mut self, regs: &dyn Registros) -> R<Codificado>;
    /// Las órdenes que la cierran.
    fn cierre(&mut self) -> Vec<u32>;
    /// La lleva el VCE de Vega y no el motor que decodifica.
    fn del_vce(&self) -> bool {
        false
    }
}

pub struct Codificador {
    cliente: u32,
    abierta: bool,
    diez: bool,
    ancho: u32,
    alto: u32,
    ordenes: BuferVideo,
    ajustes: Ajustes,
    sesion: BuferVideo,
    referencias: BuferVideo,
    salida: BuferVideo,
    respuesta: BuferVideo,
    cabeceras: Vec<u8>,
    /// Cuadros desde el último clave, cuántos claves van y cuántas tareas.
    cuenta: u32,
    idr: u32,
    tarea: u32,
    /// El siguiente tiene que ser clave.
    pedir_clave: bool,
    /// El que está en el motor lo es.
    en_vuelo_clave: bool,
}

/// `level_idc` para una imagen de ese tamaño a 30 cuadros por segundo.
pub(super) fn nivel(h265: bool, ancho: u32, alto: u32) -> u32 {
    let muestras = u64::from(ancho) * u64::from(alto);
    if h265 {
        // Treinta veces el número del nivel.
        match muestras {
            0..=552_960 => 90,
            552_961..=983_040 => 93,
            983_041..=2_228_224 => 123,
            _ => 153,
        }
    } else {
        match muestras.div_ceil(256) {
            0..=1620 => 30,
            1621..=3600 => 31,
            3601..=8192 => 41,
            8193..=8704 => 42,
            8705..=22080 => 50,
            _ => 51,
        }
    }
}

impl Codificador {
    pub fn nuevo(
        memorias: &Memorias,
        generacion: Generacion,
        menor: u32,
        cliente: u32,
        pedido: Pedido,
    ) -> R<Codificador> {
        let Pedido { h265, ancho, alto, diez, control } = pedido;
        if generacion == Generacion::Uvd7 && (!h265 || diez) {
            return Err(Falla::nueva("video: UVD 7 solo codifica H.265 de 8 bits"));
        }
        let minimo = if h265 { 130 } else { 128 };
        if ancho < minimo || alto < 128 || ancho > ANCHO_MAXIMO || alto > ALTO_MAXIMO || ancho % 2 != 0 || alto % 2 != 0 {
            return Err(Falla::nueva(format!(
                "video: no se codifica {ancho}×{alto}: lados pares, de {minimo}×128 a {ANCHO_MAXIMO}×{ALTO_MAXIMO}"
            )));
        }
        let lado = if h265 { 64 } else { 16 };
        let (ancho_codificado, alto_codificado) = (ancho.next_multiple_of(lado), alto.next_multiple_of(16));
        let ajustes = Ajustes {
            generacion,
            h265,
            menor,
            ancho,
            alto,
            ancho_codificado,
            alto_codificado,
            diez,
            control,
            nivel: nivel(h265, ancho_codificado, alto_codificado),
        };
        let forma = Forma {
            ancho,
            alto,
            ancho_codificado,
            alto_codificado,
            diez,
            nivel: ajustes.nivel,
            cuantizador_variable: control.con_tasa(),
            bits_de_cuadro: escritura::BITS_DE_CUENTA,
            control_de_filtro: true,
        };
        let cabeceras = if h265 { escritura::h265(&forma) } else { escritura::h264(&forma) };
        // Un cuadro codificado no pasa de lo que mide sin codificar.
        let bytes = u64::from(ancho_codificado) * u64::from(alto_codificado) * 3 / 2 * if diez { 2 } else { 1 };
        let largo_salida = (bytes.max(1 << 20) as usize).next_multiple_of(4096);
        let sesion = memorias.reservar_video(DEL_FIRMWARE, 4096)?;
        limpiar(&sesion, 0, sesion.largo());
        Ok(Codificador {
            cliente,
            abierta: false,
            diez,
            ancho,
            alto,
            ordenes: memorias.reservar_video(ORDENES, 4096)?,
            sesion,
            referencias: memorias.reservar_video(ajustes.referencias().next_multiple_of(4096) as usize, 4096)?,
            salida: memorias.reservar_video(largo_salida, 4096)?,
            respuesta: memorias.reservar_video(RESPUESTA, 4096)?,
            ajustes,
            cabeceras,
            cuenta: 0,
            idr: 0,
            tarea: 0,
            pedir_clave: true,
            en_vuelo_clave: false,
        })
    }

    fn memoria(&self) -> Memoria {
        Memoria {
            sesion: self.sesion.direccion(),
            referencias: self.referencias.direccion(),
            salida: self.salida.direccion(),
            largo_salida: u32::try_from(self.salida.largo()).unwrap_or(u32::MAX),
            respuesta: self.respuesta.direccion(),
        }
    }

    fn tarea(&mut self) -> u32 {
        self.tarea = self.tarea.wrapping_add(1);
        self.tarea
    }

}

impl Sesion for Codificador {
    fn cliente(&self) -> u32 {
        self.cliente
    }

    fn forma(&self) -> (u32, u32, bool) {
        (self.ancho, self.alto, self.diez)
    }

    fn abierta(&self) -> bool {
        self.abierta
    }

    fn dar_por_abierta(&mut self) {
        self.abierta = true;
    }

    fn olvidar(&mut self) {
        self.abierta = false;
        self.pedir_clave = true;
    }

    fn ordenes(&self) -> &BuferVideo {
        &self.ordenes
    }

    fn inicio(&mut self) -> Vec<u32> {
        let n = self.tarea();
        self.pedir_clave = true;
        codificacion::iniciar(&self.ajustes, &self.memoria(), n)
    }

    fn cuadro(&mut self, origen: &Origen, clave: bool) -> Vec<u32> {
        let clave = clave || self.pedir_clave;
        if clave {
            self.cuenta = 0;
        }
        self.en_vuelo_clave = clave;
        limpiar(&self.respuesta, 0, RESPUESTA);
        let n = self.tarea();
        let cuadro = Cuadro {
            clave,
            cuenta: self.cuenta,
            idr: self.idr % 0x10000,
            luz: origen.luz,
            color: origen.color,
            paso: origen.paso,
        };
        codificacion::codificar(&self.ajustes, &self.memoria(), &cuadro, n)
    }

    fn recoger(&mut self, regs: &dyn Registros) -> R<Codificado> {
        invalidar_hdp(regs);
        let palabra = |i: usize| sacar32(&self.respuesta, i * 4);
        // Hasta dónde escribió y desde dónde; UVD 7 lo dice con otro reparto y
        // su estado es cero cuando salió bien.
        let (mal, hasta, desde) = if self.ajustes.generacion == Generacion::Uvd7 {
            (palabra(3) != 0, palabra(6), palabra(9))
        } else {
            (palabra(1) == 0, palabra(6), palabra(8))
        };
        let largo = hasta.saturating_sub(desde) as usize;
        if mal || largo == 0 || largo > self.salida.largo() {
            // Lo que se daba por referencia no sirve.
            self.pedir_clave = true;
            return Err(Falla::nueva(format!(
                "video: el codificador no entregó el cuadro (respuesta {:#x} y {:#x}, de {desde:#x} a {hasta:#x}, búfer de {:#x})",
                palabra(1),
                palabra(3),
                self.salida.largo()
            )));
        }
        let clave = self.en_vuelo_clave;
        let mut datos = if clave { self.cabeceras.clone() } else { Vec::new() };
        let previo = datos.len();
        datos.resize(previo + largo, 0);
        for (i, trozo) in datos[previo..].chunks_mut(4).enumerate() {
            let p = sacar32(&self.salida, i * 4).to_le_bytes();
            trozo.copy_from_slice(&p[..trozo.len()]);
        }
        if clave {
            self.idr = self.idr.wrapping_add(1);
            self.pedir_clave = false;
        }
        self.cuenta = self.cuenta.wrapping_add(1);
        Ok(Codificado { datos, clave })
    }

    fn cierre(&mut self) -> Vec<u32> {
        let n = self.tarea();
        codificacion::cerrar(&self.ajustes, &self.memoria(), n)
    }
}
