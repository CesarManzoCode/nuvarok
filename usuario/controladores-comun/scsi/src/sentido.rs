//! Los datos de sentido: qué le pasó a una orden, en los dos formatos que hay.

use alloc::format;
use alloc::string::String;

use controlador::familias::almacenamiento::{ClaseFallo, RegistrosAta};

use crate::{be16, be32, be64, byte};

/// Claves de sentido.
pub mod clave {
    pub const NINGUNA: u8 = 0x0;
    pub const RECUPERADO: u8 = 0x1;
    pub const NO_LISTO: u8 = 0x2;
    pub const MEDIO: u8 = 0x3;
    pub const APARATO: u8 = 0x4;
    pub const PEDIDO: u8 = 0x5;
    pub const ATENCION: u8 = 0x6;
    pub const PROTEGIDO: u8 = 0x7;
    pub const EN_BLANCO: u8 = 0x8;
    pub const FABRICANTE: u8 = 0x9;
    pub const COPIA: u8 = 0xa;
    pub const ABORTADA: u8 = 0xb;
    pub const DESBORDE: u8 = 0xd;
    pub const DISTINTO: u8 = 0xe;
}

/// Lo que dicen unos datos de sentido.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sentido {
    pub clave: u8,
    /// Código adicional y su calificador (ASC y ASCQ).
    pub asc: u8,
    pub ascq: u8,
    /// De una orden anterior que ya se había dado por buena.
    pub diferido: bool,
    /// Campo «information»: el sector malo o, en una cinta, lo que faltó mover.
    pub informacion: Option<u64>,
    /// Cinta: marca de archivo, fin del medio y bloque de otro largo.
    pub marca: bool,
    pub fin_medio: bool,
    pub largo_distinto: bool,
    /// Avance de una operación larga, de 0 a 65536.
    pub avance: Option<u16>,
    /// Los registros de una orden ATA pasada por SAT.
    pub registros_ata: Option<RegistrosAta>,
}

impl Sentido {
    /// `None` si vienen vacíos o en un formato que no es de la norma.
    pub fn leer(b: &[u8]) -> Option<Sentido> {
        match byte(b, 0) & 0x7f {
            c @ (0x70 | 0x71) if b.len() >= 3 => Some(Sentido::fijo(b, c == 0x71)),
            c @ (0x72 | 0x73) if b.len() >= 4 => Some(Sentido::por_descriptores(b, c == 0x73)),
            _ => None,
        }
    }

    fn fijo(b: &[u8], diferido: bool) -> Sentido {
        let especifico = byte(b, 15);
        let mut s = Sentido {
            clave: byte(b, 2) & 0xf,
            asc: byte(b, 12),
            ascq: byte(b, 13),
            diferido,
            informacion: (byte(b, 0) & 0x80 != 0).then(|| u64::from(be32(b, 3))),
            marca: byte(b, 2) & 0x80 != 0,
            fin_medio: byte(b, 2) & 0x40 != 0,
            largo_distinto: byte(b, 2) & 0x20 != 0,
            ..Sentido::default()
        };
        if especifico & 0x80 != 0 && matches!(s.clave, clave::NINGUNA | clave::NO_LISTO) {
            s.avance = Some(be16(b, 16));
        }
        if s.asc == 0 && s.ascq == 0x1d {
            s.registros_ata = Some(RegistrosAta {
                caracteristicas: u16::from(byte(b, 3)),
                orden: byte(b, 4),
                aparato: byte(b, 5),
                cuenta: u16::from(byte(b, 6)),
                lba: u64::from(byte(b, 9)) | u64::from(byte(b, 10)) << 8 | u64::from(byte(b, 11)) << 16,
                auxiliar: 0,
            });
            // Esos bytes son registros y no un sector.
            s.informacion = None;
        }
        s
    }

    fn por_descriptores(b: &[u8], diferido: bool) -> Sentido {
        let mut s = Sentido { clave: byte(b, 1) & 0xf, asc: byte(b, 2), ascq: byte(b, 3), diferido, ..Sentido::default() };
        let fin = b.len().min(8 + usize::from(byte(b, 7)));
        let mut d = 8;
        while d + 2 <= fin {
            let largo = usize::from(b[d + 1]);
            let Some(x) = b.get(d..d + 2 + largo) else { break };
            match x[0] {
                // Information, con su bit de validez.
                0x00 if x.len() >= 12 && x[2] & 0x80 != 0 => s.informacion = Some(be64(x, 4)),
                // Propio de la clave: el avance.
                0x02 if x.len() >= 7 && x[4] & 0x80 != 0 && matches!(s.clave, clave::NINGUNA | clave::NO_LISTO) => s.avance = Some(be16(x, 5)),
                // Stream commands: las tres banderas de las cintas.
                0x04 if x.len() >= 4 => {
                    s.marca = x[3] & 0x80 != 0;
                    s.fin_medio = x[3] & 0x40 != 0;
                    s.largo_distinto = x[3] & 0x20 != 0;
                }
                // Block commands: largo distinto del pedido.
                0x05 if x.len() >= 4 => s.largo_distinto = x[3] & 0x20 != 0,
                // ATA Status Return (SAT).
                0x09 if x.len() >= 14 => {
                    let ext = x[2] & 1 != 0;
                    let alto = |v: u8, bits: u32| if ext { u64::from(v) << bits } else { 0 };
                    s.registros_ata = Some(RegistrosAta {
                        caracteristicas: u16::from(x[3]),
                        cuenta: alto(x[4], 8) as u16 | u16::from(x[5]),
                        lba: u64::from(x[7])
                            | u64::from(x[9]) << 8
                            | u64::from(x[11]) << 16
                            | alto(x[6], 24)
                            | alto(x[8], 32)
                            | alto(x[10], 40),
                        aparato: x[12],
                        orden: x[13],
                        auxiliar: 0,
                    });
                }
                _ => {}
            }
            d += 2 + largo;
        }
        s
    }

    /// Qué clase de fallo es. Una clave de «ninguno» o «recuperado» no es un
    /// fallo: eso lo decide quien interpreta la orden.
    pub fn clase(&self) -> ClaseFallo {
        match (self.asc, self.ascq) {
            (0x3a, _) => return ClaseFallo::SinMedio,
            (0x27, 0x07) => return ClaseFallo::SinEspacio,
            (0x27, _) => return ClaseFallo::SoloLectura,
            (0x28, _) | (0x29, _) | (0x2a, 0x09) => return ClaseFallo::MedioCambiado,
            (0x21, _) => return ClaseFallo::FueraDeRango,
            (0x20, _) => return ClaseFallo::NoSoportado,
            (0x10, 0x01..=0x03) => return ClaseFallo::Proteccion,
            (0x25, _) => return ClaseFallo::Ausente,
            (0x04, _) => return ClaseFallo::NoLista,
            (0x08, _) | (0x47, _) | (0x4b, _) => return ClaseFallo::Enlace,
            _ => {}
        }
        match self.clave {
            clave::NO_LISTO => ClaseFallo::NoLista,
            clave::MEDIO => ClaseFallo::Medio,
            clave::PEDIDO => ClaseFallo::Argumento,
            clave::ATENCION => ClaseFallo::MedioCambiado,
            clave::PROTEGIDO => ClaseFallo::SoloLectura,
            clave::EN_BLANCO | clave::DESBORDE => ClaseFallo::Secuencial,
            clave::DISTINTO => ClaseFallo::Medio,
            _ if self.marca || self.fin_medio || self.largo_distinto => ClaseFallo::Secuencial,
            _ => ClaseFallo::Aparato,
        }
    }

    /// Todo lo que dice, en una frase.
    pub fn texto(&self) -> String {
        let mut t = format!("{} ({:x}/{:02x}/{:02x})", nombre_clave(self.clave), self.clave, self.asc, self.ascq);
        if let Some(que) = explicar(self.asc, self.ascq) {
            t = format!("{}: {}", t, que);
        }
        if self.diferido {
            t += ", de una orden anterior";
        }
        if let Some(i) = self.informacion {
            t += &format!(", información {}", i);
        }
        for (hay, que) in [(self.marca, ", marca de archivo"), (self.fin_medio, ", fin del medio"), (self.largo_distinto, ", bloque de otro largo")] {
            if hay {
                t += que;
            }
        }
        if let Some(a) = self.avance {
            t += &format!(", va por el {} %", u32::from(a) * 100 / 65536);
        }
        t
    }
}

pub fn nombre_clave(clave: u8) -> &'static str {
    match clave & 0xf {
        0x0 => "sin fallo",
        0x1 => "recuperado",
        0x2 => "no está lista",
        0x3 => "error del medio",
        0x4 => "error del aparato",
        0x5 => "pedido inválido",
        0x6 => "atención",
        0x7 => "protegida",
        0x8 => "en blanco",
        0x9 => "propio del fabricante",
        0xa => "copia abortada",
        0xb => "orden abortada",
        0xd => "no cabe en el medio",
        0xe => "los datos difieren",
        0xf => "completada",
        _ => "clave reservada",
    }
}

/// Lo que significa un código adicional. Si no está el par exacto se da lo
/// general de su ASC; `None` si tampoco.
pub fn explicar(asc: u8, ascq: u8) -> Option<&'static str> {
    let busca = |q: u8| TEXTOS.iter().find(|t| t.0 == asc && t.1 == q).map(|t| t.2);
    if asc == 0x40 && ascq >= 0x80 {
        return Some("falló el diagnóstico de un componente");
    }
    if asc >= 0x80 || ascq >= 0x80 {
        return Some("código propio del fabricante");
    }
    busca(ascq).or_else(|| busca(0))
}

/// Los códigos de la lista de T10 que da un disco, una óptica, una cinta o su puente.
const TEXTOS: &[(u8, u8, &str)] = &[
    (0x00, 0x01, "marca de archivo"),
    (0x00, 0x02, "fin de la partición o del medio"),
    (0x00, 0x04, "comienzo de la partición o del medio"),
    (0x00, 0x05, "fin de los datos"),
    (0x00, 0x16, "operación en marcha"),
    (0x00, 0x1d, "registros de la orden ATA"),
    (0x02, 0x00, "no terminó de posicionarse"),
    (0x03, 0x00, "falla de escritura del periférico"),
    (0x04, 0x00, "no está lista, sin decir por qué"),
    (0x04, 0x01, "se está preparando"),
    (0x04, 0x02, "hay que arrancarla con START STOP UNIT"),
    (0x04, 0x03, "necesita que alguien intervenga"),
    (0x04, 0x04, "se está formateando"),
    (0x04, 0x07, "tiene una operación en marcha"),
    (0x04, 0x08, "tiene una escritura larga en marcha"),
    (0x04, 0x09, "se está probando a sí misma"),
    (0x04, 0x11, "espera el permiso de NOTIFY (ENABLE SPINUP)"),
    (0x04, 0x1b, "se está saneando"),
    (0x05, 0x00, "no responde a la selección"),
    (0x08, 0x00, "falló la comunicación con la unidad"),
    (0x08, 0x01, "la unidad no contestó a tiempo"),
    (0x08, 0x03, "error de CRC en el enlace Ultra DMA"),
    (0x09, 0x00, "error de seguimiento de la pista"),
    (0x0b, 0x00, "aviso"),
    (0x0b, 0x01, "aviso: pasó la temperatura indicada"),
    (0x0b, 0x02, "aviso: la caja está degradada"),
    (0x0c, 0x00, "error de escritura"),
    (0x0c, 0x02, "error de escritura: no se pudo reasignar"),
    (0x0c, 0x09, "error de escritura: se perdió la transmisión"),
    (0x10, 0x00, "error de CRC o ECC en el identificador"),
    (0x10, 0x01, "no coincide la guarda de protección"),
    (0x10, 0x02, "no coincide la etiqueta de aplicación"),
    (0x10, 0x03, "no coincide la etiqueta de referencia"),
    (0x11, 0x00, "lectura irrecuperable"),
    (0x11, 0x01, "se agotaron los reintentos de lectura"),
    (0x11, 0x04, "lectura irrecuperable: no se pudo reasignar"),
    (0x11, 0x05, "error de L-EC sin corregir"),
    (0x11, 0x14, "lectura irrecuperable: el sector fue marcado malo"),
    (0x14, 0x00, "no se encontró lo grabado"),
    (0x14, 0x03, "no se encontró el fin de los datos"),
    (0x15, 0x00, "error de posicionamiento"),
    (0x17, 0x00, "dato recuperado sin corrección"),
    (0x18, 0x00, "dato recuperado con corrección"),
    (0x19, 0x00, "error en la lista de defectos"),
    (0x1a, 0x00, "largo de la lista de parámetros incorrecto"),
    (0x1b, 0x00, "transferencia de otro largo"),
    (0x1d, 0x00, "la comparación no coincide"),
    (0x20, 0x00, "código de orden que no conoce"),
    (0x21, 0x00, "sector fuera del medio"),
    (0x21, 0x02, "dirección inválida para escribir"),
    (0x21, 0x04, "escritura fuera de orden en una zona secuencial"),
    (0x22, 0x00, "función no permitida"),
    (0x24, 0x00, "campo inválido en la orden"),
    (0x25, 0x00, "no existe esa unidad lógica"),
    (0x26, 0x00, "campo inválido en los parámetros"),
    (0x26, 0x01, "parámetro que no admite"),
    (0x26, 0x02, "valor de parámetro inválido"),
    (0x27, 0x00, "protegida contra escritura"),
    (0x27, 0x01, "protegida contra escritura por el aparato"),
    (0x27, 0x02, "protegida contra escritura por programa"),
    (0x27, 0x07, "se acabó el espacio asignable"),
    (0x28, 0x00, "pasó a estar lista: puede haber otro medio"),
    (0x29, 0x00, "se encendió o se reinició"),
    (0x29, 0x01, "se encendió"),
    (0x29, 0x02, "se reinició el bus"),
    (0x29, 0x03, "se la reinició"),
    (0x29, 0x04, "se reinició sola"),
    (0x29, 0x07, "perdió la conexión I_T"),
    (0x2a, 0x00, "cambiaron sus parámetros"),
    (0x2a, 0x01, "cambiaron sus páginas de modo"),
    (0x2a, 0x09, "cambió la capacidad"),
    (0x2c, 0x00, "órdenes fuera de secuencia"),
    (0x2f, 0x00, "otro iniciador canceló las órdenes"),
    (0x30, 0x00, "medio incompatible"),
    (0x30, 0x02, "no puede leer el medio: formato incompatible"),
    (0x30, 0x03, "tiene puesto un cartucho de limpieza"),
    (0x30, 0x05, "no puede escribir el medio: formato incompatible"),
    (0x31, 0x00, "el formato del medio está dañado"),
    (0x31, 0x01, "falló el formateo"),
    (0x32, 0x00, "no queda lugar para reasignar defectos"),
    (0x35, 0x00, "falló un servicio de la caja"),
    (0x37, 0x00, "redondeó un parámetro"),
    (0x38, 0x07, "se cruzó el umbral de espacio asignado"),
    (0x39, 0x00, "no guarda parámetros"),
    (0x3a, 0x00, "no hay medio"),
    (0x3a, 0x01, "no hay medio, con la bandeja cerrada"),
    (0x3a, 0x02, "no hay medio, con la bandeja abierta"),
    (0x3b, 0x00, "error de posición en la cinta"),
    (0x3e, 0x00, "todavía no se configuró sola"),
    (0x3e, 0x01, "falló la unidad"),
    (0x3e, 0x02, "la unidad no terminó a tiempo"),
    (0x3e, 0x03, "falló su prueba"),
    (0x3f, 0x00, "cambió la forma de trabajar del aparato"),
    (0x3f, 0x01, "cambió su firmware"),
    (0x3f, 0x03, "cambiaron sus datos de INQUIRY"),
    (0x3f, 0x0e, "cambió la lista de unidades lógicas"),
    (0x43, 0x00, "error de mensaje"),
    (0x44, 0x00, "falla interna"),
    (0x45, 0x00, "falló la selección"),
    (0x47, 0x00, "error de paridad en el bus"),
    (0x47, 0x03, "error de CRC en el bus"),
    (0x48, 0x00, "el aparato avisó de un error del iniciador"),
    (0x49, 0x00, "mensaje inválido"),
    (0x4b, 0x00, "error en la fase de datos"),
    (0x4e, 0x00, "órdenes superpuestas"),
    (0x51, 0x00, "falló el borrado"),
    (0x52, 0x00, "falla del cartucho"),
    (0x53, 0x00, "no se pudo cargar o expulsar"),
    (0x53, 0x02, "está bloqueada la expulsión"),
    (0x55, 0x00, "falta de recursos en el aparato"),
    (0x57, 0x00, "no se pudo leer el índice"),
    (0x5a, 0x01, "alguien pidió sacar el medio"),
    (0x5d, 0x00, "predice que va a fallar"),
    (0x5e, 0x00, "está en bajo consumo"),
    (0x63, 0x00, "terminó el espacio de la pista"),
    (0x64, 0x00, "el modo no sirve para esta pista"),
    (0x64, 0x01, "paquete inválido para esta pista"),
    (0x65, 0x00, "falla de tensión"),
    (0x6f, 0x00, "falló el acuerdo de claves de protección contra copia"),
    (0x6f, 0x03, "el sector está cifrado y no hay clave"),
    (0x6f, 0x04, "la región del medio no es la de la unidad"),
    (0x72, 0x00, "error al cerrar la sesión"),
    (0x72, 0x04, "la pista reservada está vacía o a medias"),
    (0x73, 0x00, "error de grabación"),
    (0x73, 0x02, "está llena la zona de ajuste de potencia"),
    (0x74, 0x00, "error de seguridad"),
    (0x74, 0x71, "no se tiene acceso: la unidad está bloqueada"),
];
