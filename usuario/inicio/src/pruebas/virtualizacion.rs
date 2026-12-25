//! Virtualización (AMD-V o Intel VT-x): una máquina virtual con un procesador virtual que
//! ejecuta `hlt`. Si la plataforma no la soporta se muestra como tal.

use alloc::format;
use alloc::string::String;

use biblioteca as nv;
use nv::interfaz::mapeo;
use nv::{Error, Memoria, Recurso};

use crate::apoyo::en_hilo;
use crate::ctx::Ctx;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};

/// Código de salida de `hlt` (el de SVM; en Intel el núcleo lo traduce).
const SALIDA_HLT: u64 = 0x78;

pub fn ejecutar(informe: &mut Informe, ctx: &Ctx) {
    informe.seccion("virtualización");
    informe.probar("Máquina virtual y procesador virtual (hlt)", || maquina(ctx));
}

/// Resultado que viaja desde el hilo que corre el invitado: texto de lo medido
/// o el error del núcleo con su descripción.
type Salida = Result<String, (Option<Error>, String)>;

fn pasar(falla: Falla) -> (Option<Error>, String) {
    (falla.error(), String::from(falla.descripcion()))
}

fn en_el_hilo(raiz: nv::Manija) -> Salida {
    let recurso = Recurso::desde_manija(raiz);
    ejecutar_invitado(&recurso).map_err(pasar)
}

fn ejecutar_invitado(recurso: &Recurso) -> Result<String, Falla> {
    let maquina = recurso.crear_maquina().en("MaquinaCrear")?;
    let memoria = Memoria::crear(8192).en("MemoriaCrear(memoria del invitado)")?;
    // Página 0: datos y pila del invitado; página 1: su código, un `hlt`.
    memoria.escribir(4096, &[0xF4]).en("MemoriaEscribir(código del invitado)")?;
    maquina
        .mapear(&memoria, 0, 0, 4096, mapeo::LEER | mapeo::ESCRIBIR)
        .en("MaquinaMapear(datos)")?;
    maquina
        .mapear(&memoria, 4096, 0x1000, 4096, mapeo::LEER | mapeo::EJECUTAR)
        .en("MaquinaMapear(código)")?;
    let procesador = maquina.crear_procesador(0x1000).en("ProcesadorVirtualCrear")?;
    let salida = procesador.correr().en("ProcesadorVirtualCorrer")?;
    exigir(salida.codigo == SALIDA_HLT, || {
        format!(
            "el invitado salió con el código {:#x} (info1 {:#x}, info2 {:#x}) y debía salir con {:#x} (HLT)",
            salida.codigo, salida.info1, salida.info2, SALIDA_HLT
        )
    })?;
    maquina.desmapear(0x1000, 4096).en("MaquinaDesmapear")?;
    Ok(format!(
        "salió con el código {:#x} (HLT), rip siguiente {:#x}",
        salida.codigo, salida.rip_siguiente
    ))
}

fn maquina(ctx: &Ctx) -> R {
    // El procesador virtual queda ligado al hilo que lo crea: todo corre en un
    // hilo aparte, con límite de tiempo, por si el invitado no sale.
    let raiz = ctx.raiz()?.duplicar_igual().en("ManijaDuplicar")?;
    let salida = en_hilo("invitado", 3000, move || en_el_hilo(raiz))?;
    match salida {
        Ok(texto) => Ok(dice(
            "creó una máquina virtual con 8 KiB, un procesador virtual en 0x1000 y lo corrió",
            texto,
        )),
        Err((Some(error), texto)) => Err(Falla::con_error(texto, error)),
        Err((None, texto)) => Err(Falla::texto(texto)),
    }
}
