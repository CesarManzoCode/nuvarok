//! El VMCS completo en el registro, cuando el procesador rechaza una entrada
//! o informa algo que el núcleo no espera.

use core::fmt;

use super::vmx::{campo, intentar_leer};

/// Campos seguidos de los ocho segmentos, en el orden del VMCS.
const SEGMENTOS: [&str; 8] = ["ES", "CS", "SS", "DS", "FS", "GS", "LDTR", "TR"];

const CONTROLES: &[(&str, u32)] = &[
    ("pines", campo::PINES),
    ("primarios", campo::PRIMARIOS),
    ("secundarios", campo::SECUNDARIOS),
    ("salida", campo::CONTROLES_SALIDA),
    ("entrada", campo::CONTROLES_ENTRADA),
    ("excepciones", campo::EXCEPCIONES),
    ("máscara #PF", campo::PF_MASCARA),
    ("valor #PF", campo::PF_VALOR),
    ("valores CR3", campo::CANTIDAD_CR3),
    ("VPID", campo::VPID),
    ("EPTP", campo::EPTP),
    ("mapa MSR", campo::MAPA_MSR),
    ("APIC virtual", campo::APIC_VIRTUAL),
    ("umbral TPR", campo::UMBRAL_TPR),
    ("desplazamiento TSC", campo::DESPLAZAMIENTO_TSC),
    ("máscara CR0", campo::MASCARA_CR0),
    ("sombra CR0", campo::SOMBRA_CR0),
    ("máscara CR4", campo::MASCARA_CR4),
    ("sombra CR4", campo::SOMBRA_CR4),
    ("MSR al entrar", campo::ENTRADA_CARGAR_MSR),
    ("cuántos", campo::ENTRADA_CANTIDAD_CARGAR),
    ("MSR al salir, guardar", campo::SALIDA_GUARDAR_MSR),
    ("cuántos", campo::SALIDA_CANTIDAD_GUARDAR),
    ("MSR al salir, cargar", campo::SALIDA_CARGAR_MSR),
    ("cuántos", campo::SALIDA_CANTIDAD_CARGAR),
    ("evento inyectado", campo::EVENTO_INYECTADO),
    ("código", campo::CODIGO_INYECTADO),
    ("largo", campo::LARGO_INYECTADO),
];

const SALIDA: &[(&str, u32)] = &[
    ("error de instrucción", campo::ERROR_INSTRUCCION),
    ("motivo", campo::MOTIVO),
    ("calificación", campo::CALIFICACION),
    ("lineal", campo::DIRECCION_LINEAL),
    ("física", campo::DIRECCION_FISICA),
    ("evento", campo::EVENTO_SALIDA),
    ("código", campo::CODIGO_SALIDA),
    ("evento original", campo::EVENTO_ORIGINAL),
    ("código original", campo::CODIGO_ORIGINAL),
    ("largo", campo::LARGO_INSTRUCCION),
    ("detalle", campo::DETALLE_INSTRUCCION),
];

const INVITADO: &[(&str, u32)] = &[
    ("CR0", campo::CR0),
    ("CR3", campo::CR3),
    ("CR4", campo::CR4),
    ("EFER", campo::EFER),
    ("PAT", campo::PAT),
    ("DR7", campo::DR7),
    ("DEBUGCTL", campo::DEBUGCTL),
    ("RIP", campo::RIP),
    ("RSP", campo::RSP),
    ("RFLAGS", campo::RFLAGS),
    ("interruptibilidad", campo::INTERRUPTIBILIDAD),
    ("actividad", campo::ACTIVIDAD),
    ("depuración pendiente", campo::DEPURACION_PENDIENTE),
    ("enlace", campo::ENLACE),
    ("SYSENTER_CS", campo::SYSENTER_CS),
    ("SYSENTER_ESP", campo::SYSENTER_ESP),
    ("SYSENTER_EIP", campo::SYSENTER_EIP),
    ("base GDTR", campo::BASE_GDTR),
    ("límite GDTR", campo::LIMITE_GDTR),
    ("base IDTR", campo::BASE_IDTR),
    ("límite IDTR", campo::LIMITE_IDTR),
    ("PDPTE0", campo::PDPTE0),
    ("PDPTE1", campo::PDPTE0 + 2),
    ("PDPTE2", campo::PDPTE0 + 4),
    ("PDPTE3", campo::PDPTE0 + 6),
];

const ANFITRION: &[(&str, u32)] = &[
    ("CR0", campo::ANFITRION_CR0),
    ("CR3", campo::ANFITRION_CR3),
    ("CR4", campo::ANFITRION_CR4),
    ("EFER", campo::ANFITRION_EFER),
    ("PAT", campo::ANFITRION_PAT),
    ("RSP", campo::ANFITRION_RSP),
    ("RIP", campo::ANFITRION_RIP),
    ("CS", campo::ANFITRION_SELECTOR_CS),
    ("SS", campo::ANFITRION_SELECTOR_SS),
    ("DS", campo::ANFITRION_SELECTOR_DS),
    ("ES", campo::ANFITRION_SELECTOR_ES),
    ("FS", campo::ANFITRION_SELECTOR_FS),
    ("GS", campo::ANFITRION_SELECTOR_GS),
    ("TR", campo::ANFITRION_SELECTOR_TR),
    ("base FS", campo::ANFITRION_BASE_FS),
    ("base GS", campo::ANFITRION_BASE_GS),
    ("base TR", campo::ANFITRION_BASE_TR),
    ("base GDTR", campo::ANFITRION_BASE_GDTR),
    ("base IDTR", campo::ANFITRION_BASE_IDTR),
    ("SYSENTER_CS", campo::ANFITRION_SYSENTER_CS),
    ("SYSENTER_ESP", campo::ANFITRION_SYSENTER_ESP),
    ("SYSENTER_EIP", campo::ANFITRION_SYSENTER_EIP),
];

/// Campos por línea del registro.
const POR_LINEA: usize = 6;

/// Una línea: nombre y valor de cada campo (`None` si el procesador no lo tiene).
struct Linea([Option<(&'static str, Option<u64>)>; POR_LINEA]);

impl Linea {
    /// Lee hasta `POR_LINEA` campos.
    ///
    /// # Seguridad
    /// En operación VMX e IF = 0.
    unsafe fn leer(campos: &[(&'static str, u32)]) -> Linea {
        let mut linea = [None; POR_LINEA];
        for (lugar, &(nombre, campo)) in linea.iter_mut().zip(campos) {
            // SEGURIDAD: por contrato de la función.
            *lugar = Some((nombre, unsafe { intentar_leer(campo) }));
        }
        Linea(linea)
    }
}

impl fmt::Display for Linea {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (nombre, valor) in self.0.iter().flatten() {
            match valor {
                Some(v) => write!(f, " {nombre}={v:#x}")?,
                None => write!(f, " {nombre}=-")?,
            }
        }
        Ok(())
    }
}

/// Muestra todo el VMCS actual, sin reservar memoria.
///
/// # Seguridad
/// En operación VMX e IF = 0, con un VMCS actual.
pub unsafe fn mostrar() {
    for (titulo, campos) in
        [("controles", CONTROLES), ("salida", SALIDA), ("invitado", INVITADO), ("anfitrión", ANFITRION)]
    {
        for grupo in campos.chunks(POR_LINEA) {
            // SEGURIDAD: por contrato de la función.
            let linea = unsafe { Linea::leer(grupo) };
            crate::error!("virtualizacion: VMCS {}:{}", titulo, linea);
        }
    }
    for (k, nombre) in SEGMENTOS.iter().enumerate() {
        let k = 2 * k as u32;
        let campos = [
            ("selector", campo::SELECTOR_ES + k),
            ("base", campo::BASE_ES + k),
            ("límite", campo::LIMITE_ES + k),
            ("derechos", campo::DERECHOS_ES + k),
        ];
        // SEGURIDAD: por contrato de la función.
        let linea = unsafe { Linea::leer(&campos) };
        crate::error!("virtualizacion: VMCS segmento {}:{}", nombre, linea);
    }
}
