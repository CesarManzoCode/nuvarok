//! El mensaje inicial y las manijas con que arrancó el programa.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::Inicio;
use nv::interfaz::VERSION_INTERFAZ;

use crate::informe::{Falla, Informe, dice, exigir};

pub fn ejecutar(informe: &mut Informe, inicio: &Inicio) {
    informe.seccion("arranque");
    informe.probar_con("MensajeInicial", |detalle| {
        let mensaje = inicio.mensaje().ok_or_else(|| {
            Falla::texto("el programa no recibió el mensaje inicial (rdi y rsi no tienen su forma)")
        })?;
        exigir(mensaje.version == VERSION_INTERFAZ, || {
            format!(
                "versión {} del mensaje, la biblioteca habla la {}",
                mensaje.version, VERSION_INTERFAZ
            )
        })?;
        let (canal, base) = inicio.argumentos();
        detalle.push(format!("rdi (canal inicial) = {}, rsi (base) = {:#x}", canal, base));
        let mut faltan: Vec<&str> = Vec::new();
        if inicio.proceso().is_none() {
            faltan.push("proceso propio");
        }
        if inicio.hilo().is_none() {
            faltan.push("hilo propio");
        }
        if inicio.grupo_raiz().is_none() {
            faltan.push("grupo raíz");
        }
        if inicio.recurso_raiz().is_none() {
            faltan.push("recurso raíz");
        }
        for (nombre, memoria) in inicio.programas() {
            let tamano = memoria.tamano().unwrap_or(0);
            detalle.push(format!("paquete de arranque: {} ({} bytes)", nombre, tamano));
        }
        if let Some(previo) = inicio.registro_previo() {
            detalle.push(format!(
                "registro del arranque anterior: {} bytes",
                previo.tamano().unwrap_or(0)
            ));
        }
        if let Some(volcado) = inicio.volcado_previo() {
            detalle.push(format!(
                "volcado del fallo del arranque anterior: {} bytes (se resume en la sección de seguridad)",
                volcado.tamano().unwrap_or(0)
            ));
        }
        for suelta in inicio.otras() {
            detalle.push(format!(
                "manija sin papel conocido: papel {} {:?} «{}»",
                suelta.papel, suelta.tipo, suelta.nombre
            ));
        }
        exigir(faltan.is_empty(), || {
            format!("faltan manijas iniciales: {}", faltan.join(", "))
        })?;
        let programas: Vec<String> = inicio.programas().map(|(n, _)| String::from(n)).collect();
        Ok(dice(
            format!(
                "mensaje versión {} con {} manijas, base {:#x}",
                mensaje.version, mensaje.cantidad_manijas, mensaje.base_programa
            ),
            format!(
                "página de tiempo en {:#x}, {} archivos de arranque",
                mensaje.pagina_tiempo,
                programas.len()
            ),
        ))
    });
}
