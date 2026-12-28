//! Lo que las piezas compartidas (GART, espacios de clientes, anillos y
//! sucesos) preguntan a la generación de la gráfica. Renoir y sus hermanas
//! contestan con sus piezas de siempre; las demás, con las tablas de `motor`.

use super::anillo::{AnilloMotor, CAMPANA_COMPUTO, CAMPANA_GRAFICOS, CAMPANA_SDMA0};
use super::concentrador::{Concentrador, GENERAL, GRAFICO, Vaciado, Video};
use super::interrupciones::{self as i, Entrada};
use super::paquetes::*;
use super::registros::*;
use super::volcado;
use crate::interfaz::{Falla, Motor, R, Registros};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Cuál de los dos concentradores de memoria.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Parte {
    /// MMHUB: pantalla, PSP, interrupciones y, hasta GFX9, copias.
    General,
    /// GFXHUB: el motor gráfico.
    Grafico,
}

/// Lo que un concentrador necesita saber para programarse.
#[derive(Clone, Copy, Debug)]
pub struct Mapa {
    pub video: Video,
    /// Tabla de la GART (física), primera y última dirección.
    pub gart: (u64, u64, u64),
    /// Página física de la memoria de video para lo que cae fuera.
    pub fuera: u64,
    /// Página de bus para lo que falla al traducirse.
    pub descarte: u64,
}

/// Un trabajo que va a entrar en un anillo.
#[derive(Clone, Copy, Debug)]
pub struct Trabajo {
    pub motor: Motor,
    /// Palabra del anillo donde empieza lo que se arma.
    pub puesto: u64,
    /// Dónde escribe el anillo sus vallas y la última emitida.
    pub valla: u64,
    pub anterior: u64,
    pub ib: u64,
    pub palabras: u32,
    pub vmid: u32,
}

/// Qué quiere decir una entrada del anillo de interrupciones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aviso {
    Fin(Motor),
    Rechazo(&'static str),
    Fallo(Parte),
    Pantalla,
    Otro,
}

pub trait Generacion {
    // --- Memoria ---

    fn video(&self, regs: &dyn Registros) -> R<Video>;
    /// Puente del bus y HDP, antes de programar los concentradores.
    fn preparar_bus(&self, regs: &dyn Registros, video: &Video);
    fn programar(&self, regs: &dyn Registros, parte: Parte, mapa: &Mapa) -> R<()>;
    fn vaciar(&self, regs: &dyn Registros, parte: Parte, vmid: u32, modo: Vaciado) -> R<()>;
    fn fijar_tabla(&self, regs: &dyn Registros, parte: Parte, vmid: u32, fisica: u64);
    fn quitar_tabla(&self, regs: &dyn Registros, parte: Parte, vmid: u32);
    fn tomar_estado_fallo(&self, regs: &dyn Registros, parte: Parte) -> u32;
    fn informe(&self, regs: &dyn Registros, parte: Parte) -> String;
    fn vaciar_hdp(&self, regs: &dyn Registros);
    fn invalidar_hdp(&self, regs: &dyn Registros);
    /// Permisos de una página de la GART.
    fn pte_gart(&self) -> u64;
    /// Una página de cliente con los bits propios de la generación.
    fn pte(&self, pte: u64) -> u64;
    /// Una entrada de tabla de `nivel` sin nada puesto.
    fn pte_vacia(&self, nivel: u32) -> u64;

    // --- Anillos ---

    /// Índice de la campana, en palabras de 32 bits.
    fn campana(&self, motor: Motor) -> u32;
    fn cerrar(&self, v: &mut Vec<u32>, motor: Motor, direccion: u64, valor: u64);
    /// Lo que va en el anillo para correr un trabajo, sin su valla.
    fn trabajo(&self, v: &mut Vec<u32>, t: &Trabajo);
    /// Lo que va detrás de la valla de un trabajo de gráficos.
    fn tras_valla(&self, v: &mut Vec<u32>);
    fn volcado(&self, regs: &dyn Registros, anillo: &AnilloMotor) -> String;

    // --- Interrupciones ---

    fn aviso(&self, e: &Entrada) -> Aviso;
}

/// GFX 9.3: Renoir, Lucienne, Barceló y Cezanne.
pub struct Renoir;

fn concentrador(parte: Parte) -> Concentrador {
    match parte {
        Parte::General => GENERAL,
        Parte::Grafico => GRAFICO,
    }
}

impl Generacion for Renoir {
    fn video(&self, regs: &dyn Registros) -> R<Video> {
        GENERAL.video(regs)
    }

    fn preparar_bus(&self, regs: &dyn Registros, video: &Video) {
        NBIF_AJUSTE_FUNCION6.cambiar(regs, 1 << 23, 0);
        CAMPANAS_ABIERTAS.cambiar(regs, 1, 1);
        HDP_VARIOS.cambiar(regs, 1, 1);
        HDP_BASE.escribir(regs, (video.desde >> 8) as u32);
        HDP_BASE_ALTA.escribir(regs, (video.desde >> 40) as u32);
        vaciar_hdp(regs);
        invalidar_hdp(regs);
    }

    fn programar(&self, regs: &dyn Registros, parte: Parte, m: &Mapa) -> R<()> {
        if parte == Parte::Grafico {
            let v = GRAFICO.video(regs)?;
            if v != m.video {
                return Err(Falla::nueva(format!("GFXHUB ve la memoria de video en {v:x?} y el MMHUB en {:x?}", m.video)));
            }
        }
        concentrador(parte).programar(regs, &m.video, m.gart, m.fuera, m.descarte)
    }

    fn vaciar(&self, regs: &dyn Registros, parte: Parte, vmid: u32, modo: Vaciado) -> R<()> {
        concentrador(parte).vaciar(regs, vmid, modo)
    }

    fn fijar_tabla(&self, regs: &dyn Registros, parte: Parte, vmid: u32, fisica: u64) {
        concentrador(parte).fijar_tabla(regs, vmid, fisica);
    }

    fn quitar_tabla(&self, regs: &dyn Registros, parte: Parte, vmid: u32) {
        concentrador(parte).quitar_tabla(regs, vmid);
    }

    fn tomar_estado_fallo(&self, regs: &dyn Registros, parte: Parte) -> u32 {
        concentrador(parte).tomar_estado_fallo(regs)
    }

    fn informe(&self, regs: &dyn Registros, parte: Parte) -> String {
        concentrador(parte).informe(regs)
    }

    fn vaciar_hdp(&self, regs: &dyn Registros) {
        vaciar_hdp(regs);
    }

    fn invalidar_hdp(&self, regs: &dyn Registros) {
        invalidar_hdp(regs);
    }

    fn pte_gart(&self) -> u64 {
        super::gart::PTE_GART
    }

    fn pte(&self, pte: u64) -> u64 {
        pte
    }

    /// En cero, el aparato la toma por una tabla rota: el fallo sale sin
    /// reintento y el CP se queda detenido aunque después haya página (E-208).
    /// Así la toma por una página que falta, y repite el acceso.
    fn pte_vacia(&self, nivel: u32) -> u64 {
        if nivel == 0 { super::gart::PTE_EJECUTAR } else { super::gart::PTE_HOJA }
    }

    fn campana(&self, motor: Motor) -> u32 {
        match motor {
            Motor::Graficos => CAMPANA_GRAFICOS,
            Motor::Computo => CAMPANA_COMPUTO,
            Motor::Copias => CAMPANA_SDMA0,
        }
    }

    fn cerrar(&self, v: &mut Vec<u32>, motor: Motor, direccion: u64, valor: u64) {
        if motor == Motor::Copias {
            sdma_valla(v, direccion, valor);
        } else {
            pm4_valla(v, direccion, valor);
        }
    }

    fn trabajo(&self, v: &mut Vec<u32>, t: &Trabajo) {
        if t.motor == Motor::Copias {
            // El SDMA cumple sus paquetes en orden: no hace falta esperar al anterior.
            sdma_ib(v, t.puesto, t.ib, t.palabras, t.vmid);
            return;
        }
        let grafico = t.motor == Motor::Graficos;
        pm4_esperar(v, t.valla, t.anterior as u32, grafico);
        pm4_tomar_memoria(v);
        if grafico {
            pm4_sincronizar_pfp(v);
            pm4_contexto(v);
        }
        pm4_ib(v, t.ib, t.palabras, t.vmid, grafico);
    }

    fn tras_valla(&self, v: &mut Vec<u32>) {
        pm4_cambiar_bufer(v);
    }

    fn volcado(&self, regs: &dyn Registros, anillo: &AnilloMotor) -> String {
        volcado::motor(regs, anillo)
    }

    fn aviso(&self, e: &Entrada) -> Aviso {
        aviso_soc15(e)
    }
}

/// Los avisos de toda la GFX9.
pub fn aviso_soc15(e: &Entrada) -> Aviso {
    match (e.cliente, e.fuente) {
        // Bits 2 y 3: qué microprocesador; el 0 es el de gráficos.
        (i::CLIENTE_CP, i::CP_FIN_DE_TRABAJO) => {
            Aviso::Fin(if e.anillo >> 2 & 3 == 0 { Motor::Graficos } else { Motor::Computo })
        }
        (i::CLIENTE_SDMA0, i::SDMA_AVISO) => Aviso::Fin(Motor::Copias),
        (i::CLIENTE_CP, i::CP_ORDEN_DESCONOCIDA) => Aviso::Rechazo("una orden desconocida"),
        (i::CLIENTE_CP, i::CP_REGISTRO_PRIVILEGIADO) => Aviso::Rechazo("un registro privilegiado"),
        (i::CLIENTE_CP, i::CP_INSTRUCCION_PRIVILEGIADA) => Aviso::Rechazo("una instrucción privilegiada"),
        (i::CLIENTE_MMHUB, _) => Aviso::Fallo(Parte::General),
        (i::CLIENTE_GFXHUB, _) => Aviso::Fallo(Parte::Grafico),
        (i::CLIENTE_PANTALLA, _) => Aviso::Pantalla,
        _ => Aviso::Otro,
    }
}
