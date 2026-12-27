//! Lo que deja dicho un firmware que falla: qué error, dónde iba, y lo último que
//! anotó en su registro de sucesos.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::chip::Chip;
use crate::modelos::Serie;

/// Dónde empieza la memoria de datos del chip.
const DATOS: u32 = 0x80_0000;
/// Sucesos que se muestran.
const ULTIMOS: u32 = 20;

/// Los campos de la tabla de error, en orden.
const TABLA: [&str; 37] = [
    "anotados",
    "error",
    "pc",
    "salto 1",
    "salto 2",
    "interrupción 1",
    "interrupción 2",
    "dato 1",
    "dato 2",
    "línea",
    "hora de baliza",
    "tsf bajo",
    "tsf alto",
    "gp1",
    "gp2",
    "gp3",
    "versión",
    "chip",
    "placa",
    "pc del registro",
    "marco",
    "pila",
    "orden",
    "isr0",
    "isr1",
    "isr2",
    "isr3",
    "isr4",
    "isr_pref",
    "espera",
    "l2p_control",
    "l2p_duration",
    "l2p_mhvalid",
    "l2p_addr_match",
    "lmpm_pmg_sel",
    "hora",
    "flow_handler",
];

fn nombre(error: u32) -> &'static str {
    const BASICOS: [&str; 28] = [
        "ninguno",
        "falla",
        "parámetro malo",
        "suma de comprobación mala",
        "el vigilante lo interrumpió",
        "comprobación del sistema",
        "error fatal",
        "orden mala",
        "no pudo afinar la radio",
        "temperatura",
        "frecuencia de canal inválida",
        "la tensión no está estable",
        "el bus de memoria (FH)",
        "interrumpido desde el equipo",
        "punto de acción",
        "desconocido",
        "la versión no corresponde",
        "bloqueo absoluto",
        "no pudo calibrar",
        "punto de acción de instrucción",
        "punto de acción de datos",
        "reloj del chip",
        "reloj",
        "punto de parada",
        "depuración 0",
        "depuración 1",
        "depuración 2",
        "depuración 3",
    ];
    if let Some(n) = usize::try_from(error).ok().and_then(|n| BASICOS.get(n)) {
        return n;
    }
    match error {
        0x34 => "el vigilante lo interrumpió",
        0x35 => "comprobación del sistema",
        0x37 => "la versión no corresponde",
        0x38 => "orden mala",
        0x3c => "punto de acción de datos",
        0x3d => "error fatal",
        0x46 => "reloj del chip",
        0x4c => "reloj",
        0x54 => "punto de parada",
        0x5c => "el vigilante: cola de recepción llena",
        0x64 => "el vigilante: sin memoria donde recibir",
        0x66 => "interrumpido desde el equipo",
        0x7c => "punto de acción",
        0x84 => "desconocido",
        0x86 => "punto de acción de instrucción",
        _ => "comprobación avanzada",
    }
}

impl Chip {
    /// Todo lo que se pueda leer de un fallo, en renglones.
    pub fn volcar(&mut self) -> Vec<String> {
        let mut v = self.t.volcar();
        if self.t.ausente {
            return v;
        }
        v.push(self.volcar_error().unwrap_or_else(|f| format!("la tabla de error: {}", f)));
        match self.volcar_sucesos() {
            Ok(s) if s.is_empty() => v.push(String::from("el registro de sucesos está vacío")),
            // De a cuatro por renglón.
            Ok(s) => v.extend(s.chunks(4).map(|c| c.join("; "))),
            Err(f) => v.push(format!("el registro de sucesos: {}", f)),
        }
        v
    }

    fn en_datos(&self, base: u32, palabras: u32) -> Result<(), String> {
        let fin = base.checked_add(palabras.saturating_mul(4));
        if base >= DATOS && fin.is_some_and(|f| f <= self.m.fin_datos()) { Ok(()) } else { Err(format!("el firmware la pone en {:#x}, fuera de su memoria", base)) }
    }

    fn volcar_error(&mut self) -> Result<String, String> {
        let base = self.rastro.errores;
        self.en_datos(base, TABLA.len() as u32)?;
        let d = self.t.leer_memoria(base, TABLA.len()).map_err(|f| format!("{}", f))?;
        if d.first() == Some(&0) {
            return Ok(String::from("sin error anotado por el firmware"));
        }
        let error = d.get(1).copied().unwrap_or(0);
        let detalle: Vec<String> = TABLA.iter().zip(&d).map(|(c, n)| format!("{} {:#x}", c, n)).collect();
        Ok(format!("error {:#x}, {}; {}", error, nombre(error), detalle.join(", ")))
    }

    /// Los últimos, del más viejo al más nuevo.
    fn volcar_sucesos(&mut self) -> Result<Vec<String>, String> {
        let base = self.rastro.sucesos;
        self.en_datos(base, 4)?;
        let leer = |c: &mut Chip, en: u32, n: usize| c.t.leer_memoria(en, n).map_err(|f| format!("{}", f));
        let cabeza = leer(self, base, 4)?;
        let [capacidad, con_hora, vueltas, siguiente] = cabeza[..] else { return Err(String::from("no se pudo leer")) };
        let tope = match self.rastro.largo {
            // El archivo lo da en bytes, con su cabecera.
            17.. => (self.rastro.largo - 16) / 12,
            _ if self.m.serie == Serie::K6050 => 1024,
            _ => 512,
        };
        let (capacidad, siguiente) = (capacidad.min(tope), siguiente.min(tope));
        let hay = if vueltas != 0 { capacidad } else { siguiente };
        let palabras = if con_hora == 0 { 2 } else { 3 };
        let mut v = Vec::new();
        for i in 0..hay.min(ULTIMOS) {
            // Hacia atrás desde el que se iba a escribir, dando la vuelta.
            let atras = hay.min(ULTIMOS) - i;
            let cual = if siguiente >= atras { siguiente - atras } else { (siguiente + capacidad).saturating_sub(atras) };
            let en = base + 16 + cual * palabras * 4;
            self.en_datos(en, palabras)?;
            let e = leer(self, en, palabras as usize)?;
            v.push(match e[..] {
                [suceso, hora, dato] => format!("{} µs: suceso {}, {:#x}", hora, suceso, dato),
                [suceso, dato] => format!("suceso {}, {:#x}", suceso, dato),
                _ => String::from("ilegible"),
            });
        }
        Ok(v)
    }
}
