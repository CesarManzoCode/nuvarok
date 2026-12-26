//! Lanza el servicio de Bluetooth: su canal, una conexión con el administrador
//! de aparatos, otra con el catálogo de controladores y el recurso de energía.
//! Arranca aunque no haya adaptador.

use alloc::format;
use alloc::string::String;
use alloc::vec;

use biblioteca as nv;
use bluetooth::protocolo::{NOMBRE_ADMINISTRADOR, NOMBRE_ARCHIVO, NOMBRE_CANAL};
use nv::entrada::ProgramaInicial;
use nv::interfaz::{TipoRecurso, papel};
use nv::lanzar::{Archivo, Entrega, lanzar};
use nv::{Canal, Error};

use crate::ctx::Ctx;
use crate::informe::{Con, Falla};
use crate::pruebas::administrador::Prueba as Administrador;
use crate::pruebas::catalogo::Prueba as Catalogo;

pub fn encender(
    ctx: &Ctx,
    programas: &[ProgramaInicial],
    admin: &Administrador,
    catalogo: Option<&Catalogo>,
) -> Result<bluetooth::Cliente, Falla> {
    let programa = programas.iter().find(|p| p.nombre.eq_ignore_ascii_case(NOMBRE_ARCHIVO)).ok_or_else(|| {
        Falla::con_error(format!("el paquete de arranque no trae «{}»", NOMBRE_ARCHIVO), Error::NoEncontrado)
    })?;
    let (nuestro, suyo) = Canal::crear().en("CanalCrear")?;
    let mut entregas =
        vec![Entrega { manija: suyo.en_manija(), papel: papel::CANAL, indice: 0, nombre: String::from(NOMBRE_CANAL) }];
    let del_admin = admin.conexion_para_otro()?;
    entregas.push(Entrega {
        manija: del_admin.en_manija(),
        papel: papel::CANAL,
        indice: 1,
        nombre: String::from(NOMBRE_ADMINISTRADOR),
    });
    if let Some(c) = catalogo {
        let del_catalogo = c.cliente().conectar_canal().map_err(|f| Falla::texto(format!("catálogo: {}", f)))?;
        entregas.push(Entrega {
            manija: del_catalogo.en_manija(),
            papel: papel::CANAL,
            indice: 2,
            nombre: String::from(controlador::catalogo::NOMBRE_CANAL),
        });
    }
    let energia = ctx.raiz()?.derivar(TipoRecurso::Energia).en("RecursoDerivar(Energia)")?;
    entregas.push(Entrega {
        manija: energia.en_manija(),
        papel: papel::RECURSO,
        indice: TipoRecurso::Energia as u32,
        nombre: String::from(nv::energia::NOMBRE_ENTREGA),
    });
    let archivo = Archivo::entero(NOMBRE_ARCHIVO, &programa.memoria).en("MemoriaTamano")?;
    lanzar(ctx.grupo()?, NOMBRE_CANAL, &archivo, &[], entregas)
        .map_err(|f| Falla::con_error(format!("lanzar: {}: {}", f.paso, f.detalle), f.error))?;
    Ok(bluetooth::Cliente::nuevo(nuestro))
}
