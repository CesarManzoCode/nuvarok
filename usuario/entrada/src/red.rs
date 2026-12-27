//! Lo que viaja por los canales de la vista completa: estructuras planas.

use administrador::Plano;
use controlador::familias::entrada::{Condicion, Efecto, Envolvente, Forma, InfoEje, Vibracion};

/// Cabecera de una petición. Sus cuatro primeros enteros son los de
/// `usb::Peticion`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Orden {
    pub operacion: u32,
    pub desde: u32,
    pub mascara: u32,
    pub _relleno: u32,
    pub aparato: u32,
    pub valor: u32,
    pub extra: u32,
    pub _relleno2: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct EjeRed {
    /// `controlador::familias::entrada::eje::*`.
    pub eje: u16,
    pub _relleno: u16,
    pub minimo: i32,
    pub maximo: i32,
    pub zona_muerta: i32,
    /// Unidades por milímetro; 0 si no se sabe.
    pub resolucion: i32,
}

impl From<InfoEje> for EjeRed {
    fn from(e: InfoEje) -> EjeRed {
        EjeRed { eje: e.eje, _relleno: 0, minimo: e.minimo, maximo: e.maximo, zona_muerta: e.zona_muerta, resolucion: e.resolucion }
    }
}

/// `AparatoRed::rasgos`.
pub mod rasgo {
    pub const CLICKPAD: u8 = 1 << 0;
    pub const PRESION: u8 = 1 << 1;
    pub const TAMANO: u8 = 1 << 2;
    pub const INCLINACION: u8 = 1 << 3;
    pub const BATERIA: u8 = 1 << 4;
    pub const DESPIERTA: u8 = 1 << 5;
    pub const SUPERFICIE: u8 = 1 << 6;
}

/// Ejes y botones que caben en una entrada de `LISTAR`.
pub const MAX_EJES: usize = 24;
pub const MAX_BOTONES: usize = 32;

/// Un aparato de entrada.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AparatoRed {
    /// Vale mientras siga conectado; no se vuelve a usar.
    pub id: u32,
    /// `clase::*`.
    pub clase: u32,
    /// `Conexion`.
    pub conexion: u8,
    pub contactos: u8,
    /// `rasgo::*`.
    pub rasgos: u8,
    pub motores: u8,
    pub fabricante: u16,
    pub producto: u16,
    pub version: u16,
    /// Cuántos ejes y botones tiene (pueden ser más de los que caben).
    pub total_ejes: u16,
    pub total_botones: u16,
    pub ranuras_efecto: u16,
    pub luces: u32,
    pub efectos: u32,
    /// Porcentaje, o 255 si no se sabe.
    pub bateria: u8,
    /// 0 no, 1 sí, 255 no se sabe.
    pub cargando: u8,
    pub _relleno: u16,
    pub x: EjeRed,
    pub y: EjeRed,
    pub ejes: [EjeRed; MAX_EJES],
    pub botones: [u16; MAX_BOTONES],
    pub nombre: [u8; 32],
    pub ruta: [u8; 32],
}

/// `Evento::tipo`.
pub mod tipo {
    /// `pagina`, `codigo` = uso, `estado` 0/1/2 (soltada, pulsada, repetida),
    /// `a` = modificadores.
    pub const TECLA: u32 = 1;
    /// `a`, `b` = dx, dy sin acelerar.
    pub const MOVIMIENTO: u32 = 2;
    /// `a`, `b` = vertical y horizontal en 1/120 de diente.
    pub const RUEDA: u32 = 3;
    /// `a`, `b` = posición.
    pub const POSICION: u32 = 4;
    /// `codigo` = botón, `estado` 0/1.
    pub const BOTON: u32 = 5;
    /// `codigo` = eje, `a` = valor.
    pub const EJE: u32 = 6;
    /// Le siguen `cantidad` × `ContactoRed`.
    pub const CONTACTOS: u32 = 7;
    /// Le sigue un `LapizRed`.
    pub const LAPIZ: u32 = 8;
    /// `codigo` = cuál, `estado` 0/1.
    pub const INTERRUPTOR: u32 = 9;
    /// `a` = porcentaje o -1, `b` = cargando (0, 1) o -1.
    pub const BATERIA: u32 = 10;
    /// Le sigue su `AparatoRed`.
    pub const APARECIO: u32 = 11;
    pub const SE_FUE: u32 = 12;
    /// `codigo` = `gesto::*`, `cantidad` = dedos, `estado` = `fase::*`; `a`, `b`
    /// = desplazamiento en décimas de milímetro; `c` = escala en milésimas.
    pub const GESTO: u32 = 13;
    /// Se perdieron sucesos: hay que soltar lo pulsado y volver a `LISTAR`.
    pub const PERDIDOS: u32 = 14;
}

pub mod gesto {
    pub const DESLIZAR: u16 = 1;
    pub const PELLIZCO: u16 = 2;
}

pub mod fase {
    pub const EMPIEZA: u8 = 0;
    pub const SIGUE: u8 = 1;
    pub const TERMINA: u8 = 2;
}

/// La cabecera de un suceso: un mensaje por suceso.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Evento {
    pub tipo: u32,
    pub aparato: u32,
    pub instante_ns: u64,
    pub codigo: u16,
    pub pagina: u16,
    pub estado: u8,
    pub cantidad: u8,
    pub _relleno: u16,
    pub a: i32,
    pub b: i32,
    pub c: i32,
    pub d: i32,
}

/// `ContactoRed::rasgos`.
pub mod contacto {
    pub const TOCANDO: u8 = 1 << 0;
    pub const CONFIANZA: u8 = 1 << 1;
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ContactoRed {
    pub id: u32,
    pub x: i32,
    pub y: i32,
    pub presion: u16,
    pub rasgos: u8,
    pub _relleno: u8,
    pub ancho: i32,
    pub alto: i32,
}

/// `LapizRed::rasgos`.
pub mod lapiz {
    pub const CERCA: u8 = 1 << 0;
    pub const TOCANDO: u8 = 1 << 1;
    pub const BORRADOR: u8 = 1 << 2;
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct LapizRed {
    pub x: i32,
    pub y: i32,
    pub presion: u16,
    pub inclinacion_x: i16,
    pub inclinacion_y: i16,
    pub giro: u16,
    pub rasgos: u8,
    pub botones: u8,
    pub _relleno: [u8; 6],
    pub serie: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct VibracionRed {
    pub fuerte: u16,
    pub debil: u16,
    pub gatillo_izquierdo: u16,
    pub gatillo_derecho: u16,
    pub duracion_ms: u32,
}

impl From<&Vibracion> for VibracionRed {
    fn from(v: &Vibracion) -> VibracionRed {
        VibracionRed {
            fuerte: v.fuerte,
            debil: v.debil,
            gatillo_izquierdo: v.gatillo_izquierdo,
            gatillo_derecho: v.gatillo_derecho,
            duracion_ms: v.duracion_ms,
        }
    }
}

impl From<&VibracionRed> for Vibracion {
    fn from(v: &VibracionRed) -> Vibracion {
        Vibracion {
            fuerte: v.fuerte,
            debil: v.debil,
            gatillo_izquierdo: v.gatillo_izquierdo,
            gatillo_derecho: v.gatillo_derecho,
            duracion_ms: v.duracion_ms,
        }
    }
}

/// `EfectoRed::forma`.
mod forma {
    pub const CONSTANTE: u32 = 1;
    pub const RAMPA: u32 = 2;
    pub const PERIODICA: u32 = 3;
    pub const CONDICION: u32 = 4;
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CondicionRed {
    pub centro: i16,
    pub zona_muerta: u16,
    pub coef_positivo: i16,
    pub coef_negativo: i16,
    pub tope_positivo: u16,
    pub tope_negativo: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct EfectoRed {
    pub forma: u32,
    /// La onda de una periódica o el tipo de una condición (`efecto::*`).
    pub tipo: u32,
    /// Nivel, inicio o magnitud.
    pub a: i16,
    /// Fin o desplazamiento.
    pub b: i16,
    pub fase: u16,
    pub periodo_ms: u16,
    pub direccion: u16,
    pub duracion_ms: u16,
    pub retardo_ms: u16,
    pub ataque_nivel: u16,
    pub ataque_ms: u16,
    pub caida_nivel: u16,
    pub caida_ms: u16,
    pub _relleno: u16,
    pub condiciones: [CondicionRed; 2],
}

impl From<&Efecto> for EfectoRed {
    fn from(e: &Efecto) -> EfectoRed {
        let mut r = EfectoRed {
            direccion: e.direccion,
            duracion_ms: e.duracion_ms,
            retardo_ms: e.retardo_ms,
            ataque_nivel: e.envolvente.ataque_nivel,
            ataque_ms: e.envolvente.ataque_ms,
            caida_nivel: e.envolvente.caida_nivel,
            caida_ms: e.envolvente.caida_ms,
            ..EfectoRed::default()
        };
        match e.forma {
            Forma::Constante { nivel } => (r.forma, r.a) = (forma::CONSTANTE, nivel),
            Forma::Rampa { inicio, fin } => (r.forma, r.a, r.b) = (forma::RAMPA, inicio, fin),
            Forma::Periodica { onda, magnitud, desplazamiento, fase, periodo_ms } => {
                (r.forma, r.tipo, r.a, r.b, r.fase, r.periodo_ms) = (forma::PERIODICA, onda, magnitud, desplazamiento, fase, periodo_ms)
            }
            Forma::Condicion { tipo, ejes } => {
                (r.forma, r.tipo) = (forma::CONDICION, tipo);
                r.condiciones = ejes.map(|c| CondicionRed {
                    centro: c.centro,
                    zona_muerta: c.zona_muerta,
                    coef_positivo: c.coef_positivo,
                    coef_negativo: c.coef_negativo,
                    tope_positivo: c.tope_positivo,
                    tope_negativo: c.tope_negativo,
                });
            }
        }
        r
    }
}

impl EfectoRed {
    /// `None` si la forma no existe.
    pub fn efecto(&self) -> Option<Efecto> {
        let forma = match self.forma {
            forma::CONSTANTE => Forma::Constante { nivel: self.a },
            forma::RAMPA => Forma::Rampa { inicio: self.a, fin: self.b },
            forma::PERIODICA => Forma::Periodica {
                onda: self.tipo,
                magnitud: self.a,
                desplazamiento: self.b,
                fase: self.fase,
                periodo_ms: self.periodo_ms,
            },
            forma::CONDICION => Forma::Condicion {
                tipo: self.tipo,
                ejes: self.condiciones.map(|c| Condicion {
                    centro: c.centro,
                    zona_muerta: c.zona_muerta,
                    coef_positivo: c.coef_positivo,
                    coef_negativo: c.coef_negativo,
                    tope_positivo: c.tope_positivo,
                    tope_negativo: c.tope_negativo,
                }),
            },
            _ => return None,
        };
        Some(Efecto {
            forma,
            direccion: self.direccion,
            duracion_ms: self.duracion_ms,
            retardo_ms: self.retardo_ms,
            envolvente: Envolvente {
                ataque_nivel: self.ataque_nivel,
                ataque_ms: self.ataque_ms,
                caida_nivel: self.caida_nivel,
                caida_ms: self.caida_ms,
            },
        })
    }
}

const _: () = {
    assert!(size_of::<Orden>() == 32);
    assert!(size_of::<EjeRed>() == 20);
    assert!(size_of::<AparatoRed>() == 36 + 26 * 20 + 2 * MAX_BOTONES + 64);
    assert!(size_of::<Evento>() == 40);
    assert!(size_of::<ContactoRed>() == 24);
    assert!(size_of::<LapizRed>() == 32);
    assert!(size_of::<VibracionRed>() == 12);
    assert!(size_of::<EfectoRed>() == 56);
};

// SEGURIDAD: todas son `repr(C)`, solo tienen enteros y arreglos de enteros, y su
// relleno está declarado.
unsafe impl Plano for Orden {}
unsafe impl Plano for EjeRed {}
unsafe impl Plano for AparatoRed {}
unsafe impl Plano for Evento {}
unsafe impl Plano for ContactoRed {}
unsafe impl Plano for LapizRed {}
unsafe impl Plano for VibracionRed {}
unsafe impl Plano for CondicionRed {}
unsafe impl Plano for EfectoRed {}
