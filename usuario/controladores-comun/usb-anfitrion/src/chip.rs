//! Lo que cada controlador pone: su hardware.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::usb::{
    Capacidades, Conexion, EstadoPuerto, Fin, PaqueteIsocrono, Prueba, Punto, PuertoRaiz, TipoPunto, Velocidad,
};
use controlador::modulo::Diario;
use controlador::pci::Dma;

use crate::memoria::Bufer;

/// El traductor de transacciones que va delante de un aparato lento.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TtPunto {
    /// Ranura del concentrador.
    pub ranura: u8,
    /// Su dirección en el bus.
    pub direccion: u8,
    /// Puerto de ese concentrador.
    pub puerto: u8,
    pub multiple: bool,
    pub pensar: u8,
}

/// Con qué se abre un punto.
#[derive(Clone, Copy, Debug)]
pub struct DatosPunto {
    pub ranura: u8,
    /// Dirección del aparato en el bus.
    pub aparato: u8,
    pub velocidad: Velocidad,
    pub tt: Option<TtPunto>,
    pub puerto_raiz: u8,
    pub punto: Punto,
}

impl DatosPunto {
    pub fn numero(&self) -> u32 {
        u32::from(self.punto.direccion & 0x0f)
    }

    pub fn entra(&self) -> bool {
        self.punto.es_entrada()
    }

    /// Bytes por paquete, nunca 0.
    pub fn paquete(&self) -> usize {
        usize::from(self.punto.paquete_maximo & 0x7ff).max(1)
    }

    /// Paquetes por microtrama (alta velocidad de ancho alto), de 1 a 3.
    pub fn multiplo(&self) -> u32 {
        u32::from(self.punto.por_intervalo).clamp(1, 3)
    }

    pub fn periodico(&self) -> bool {
        matches!(self.punto.tipo, TipoPunto::Interrupcion | TipoPunto::Isocrono)
    }
}

/// Una transferencia ya preparada en memoria.
pub struct Envio<'a> {
    pub tipo: TipoPunto,
    /// Dirección de bus de los 8 bytes de `SETUP`.
    pub setup: Option<u32>,
    pub datos: &'a Bufer,
    pub largo: usize,
    pub entra: bool,
    /// Termina con un paquete vacío si el largo es múltiplo del paquete.
    pub vacio: bool,
    /// Largo de cada paquete isócrono.
    pub paquetes: &'a [u32],
    pub trama: Option<u32>,
}

/// Cómo terminó una transferencia.
pub struct Resultado {
    pub fin: Fin,
    pub codigo: u32,
    pub largo: usize,
    pub paquetes: Vec<PaqueteIsocrono>,
    pub trama: u32,
}

impl Resultado {
    pub fn de(fin: Fin, codigo: u32, largo: usize) -> Resultado {
        Resultado { fin, codigo, largo, paquetes: Vec::new(), trama: 0 }
    }
}

/// Lo que un controlador tiene que contar aparte de las transferencias.
pub enum Senal {
    Puerto(u8),
    Muerto(String),
}

/// Anota en `senales` un puerto con cambios que todavía no se contaron.
/// `vistos` guarda, por puerto, los ya contados; `borrar_cambios` los quita.
pub fn avisar_puerto(vistos: &mut [u32], numero: u8, cambios: u32, senales: &mut Vec<Senal>) {
    let Some(v) = vistos.get_mut(usize::from(numero).wrapping_sub(1)) else { return };
    if cambios & !*v != 0 {
        *v |= cambios;
        senales.push(Senal::Puerto(numero));
    }
}

pub trait Chip: Send {
    /// El estado en memoria de un punto abierto (su QH o su ED).
    type Punto: Send;
    /// Los descriptores de una transferencia encolada.
    type Trabajo: Send;

    fn capacidades(&self) -> Capacidades;
    fn puertos(&self) -> Vec<PuertoRaiz>;
    fn dma(&self) -> &Dma;
    fn diario(&self) -> &Diario;
    fn describir(&self) -> String;
    fn ausente(&self) -> bool;
    fn sin_interrupciones(&self) -> bool;

    /// Apaga la causa de la interrupción y la vuelve a habilitar.
    fn atender(&mut self);
    /// Lee lo que haya que leer: puertos con cambios y si sigue vivo.
    fn sondear(&mut self, senales: &mut Vec<Senal>);

    fn estado_puerto(&mut self, puerto: u8) -> Result<EstadoPuerto, Fallo>;
    fn borrar_cambios(&mut self, puerto: u8, cambios: u32) -> Result<(), Fallo>;
    fn conectar_puerto(&mut self, puerto: u8, asentar: bool) -> Result<Conexion, Fallo>;
    fn energia_puerto(&mut self, _puerto: u8, _encender: bool) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("cortar la corriente de un puerto"))
    }
    fn deshabilitar_puerto(&mut self, puerto: u8) -> Result<(), Fallo>;
    fn suspender_puerto(&mut self, puerto: u8, despertar: bool) -> Result<(), Fallo>;
    fn reanudar_puerto(&mut self, puerto: u8) -> Result<(), Fallo>;
    fn probar_puerto(&mut self, _puerto: u8, _prueba: Prueba) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("los modos de prueba de un puerto"))
    }

    /// Reserva el ancho de banda de un punto periódico y lo enlaza.
    fn abrir(&mut self, datos: &DatosPunto) -> Result<Self::Punto, Fallo>;
    /// Cambió la dirección o el paquete de un punto vacío.
    fn redireccionar(&mut self, punto: &mut Self::Punto, datos: &DatosPunto) -> Result<(), Fallo>;
    /// Desenlaza un punto vacío y suelta lo suyo.
    fn cerrar(&mut self, punto: Self::Punto);
    fn enviar(&mut self, punto: &mut Self::Punto, envio: &Envio<'_>) -> Result<Self::Trabajo, Fallo>;
    /// El resultado de la transferencia más vieja del punto, si ya terminó.
    fn examinar(&mut self, punto: &mut Self::Punto, trabajo: &mut Self::Trabajo) -> Option<Resultado>;
    /// Suelta los descriptores de una terminada o de una cancelada (tras
    /// `parar`); se llama en el orden de la cola.
    fn soltar(&mut self, punto: &mut Self::Punto, trabajo: Self::Trabajo);
    /// Al volver, el controlador ya no toca el punto ni su memoria.
    fn parar(&mut self, punto: &mut Self::Punto) -> Result<(), Fallo>;
    /// Sigue con lo que quedó encolado tras `parar`.
    fn seguir(&mut self, punto: &mut Self::Punto);
    /// Tras soltar todo: quita la detención, conserva la secuencia y sigue.
    fn vaciar(&mut self, punto: &mut Self::Punto);
    fn secuencia_cero(&mut self, punto: &mut Self::Punto);

    fn trama(&self) -> Result<u32, Fallo>;
    /// Tiempo periódico tomado, en milésimas.
    fn ocupacion(&self) -> u32;

    fn suspender(&mut self) -> Vec<String>;
    /// `true` si perdió lo programado: queda detenido, sin tocar la memoria,
    /// hasta `reiniciar`.
    fn reanudar(&mut self, notas: &mut Vec<String>) -> Result<bool, Fallo>;
    /// Lo detiene: a partir de aquí no hace DMA.
    fn apagar(&mut self);
    /// Lo programa entero de nuevo, sin ningún punto abierto.
    fn reiniciar(&mut self) -> Result<(), Fallo>;
}
