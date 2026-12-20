//! Armado del proceso de un programa (`inicio` o uno de `ProgramaCargar`):
//! espacio, imagen en una base aleatoria con sus reubicaciones, pila, página
//! de tiempo, símbolos, hilo principal, canal inicial y mensaje inicial. El
//! hilo se arranca aparte (`Preparado::arrancar`): en `inicio`, cuando el
//! paquete de arranque ya se devolvió.

use alloc::sync::Arc;
use alloc::vec::Vec;

use comun::arranque::disposicion::{USUARIO_FIN, USUARIO_INICIO};
use comun::elf::Elf;
use comun::llamadas::{Error, Manija, derechos, mapeo, papel};

use super::Paquete;
use super::imagen::{self, Plan, Segmento};
use super::mensaje::{self, Entrega};
use crate::memoria::{Espacio, ObjetoMemoria, PAGINA, alinear_arriba};
use crate::objetos::{Canal, ManijaEnVuelo, Objeto, Recurso};
use crate::tareas::{self, Grupo, Hilo, MAX_NOMBRE, Proceso, SimbolosPrograma};

/// Tamaño de la pila del hilo principal.
pub(super) const TAMANO_PILA: u64 = 1 << 20;
/// Nombre del hilo principal.
const NOMBRE_HILO: &str = "principal";

/// Código de salida de un proceso que no se pudo armar: el error, negativo,
/// como lo devuelven las llamadas.
fn codigo_de_salida(error: Error) -> i64 {
    -(error as i64)
}

/// Un programa armado y con su mensaje inicial escrito; falta arrancar su hilo.
pub(super) struct Preparado {
    proceso: Arc<Proceso>,
    hilo: Arc<Hilo>,
    /// Dirección absoluta del punto de entrada.
    entrada: u64,
    pila: u64,
    tope_pila: u64,
    manija_canal: Manija,
    base: u64,
    tamano_imagen: u64,
    tamano_archivo: u64,
    segmentos: usize,
    reubicaciones: u64,
    pagina_tiempo: u64,
    manijas: usize,
    programas: usize,
    entregadas: usize,
    con_registro_previo: bool,
}

impl Preparado {
    /// Arranca el hilo principal: `rdi` = manija del canal inicial, `rsi` =
    /// base de carga (convención «Arranque de hilos y programas»).
    pub(super) fn arrancar(self) -> Result<(), Error> {
        let canal = u64::from(self.manija_canal);
        if let Err(error) = self.hilo.iniciar_primero(self.entrada, self.tope_pila, canal, self.base) {
            crate::error!(
                "programas: no se pudo arrancar el hilo de «{}» (entrada {:#x}, pila {:#x}): {}",
                self.proceso.nombre(),
                self.entrada,
                self.tope_pila,
                error.nombre()
            );
            self.proceso.terminar(codigo_de_salida(error));
            return Err(error);
        }
        crate::info!(
            "programas: «{}» cargado en {:#x}: imagen de {} KiB en {} segmentos ({} bytes de ELF), {} reubicaciones, entrada {:#x}",
            self.proceso.nombre(),
            self.base,
            self.tamano_imagen >> 10,
            self.segmentos,
            self.tamano_archivo,
            self.reubicaciones,
            self.entrada
        );
        crate::info!(
            "programas: «{}»: pila {:#x}..{:#x}, página de tiempo en {:#x}, {} manijas en el mensaje inicial ({} archivos del paquete, {} entregadas por quien lo cargó, registro previo: {}) y el canal inicial en la manija {}",
            self.proceso.nombre(),
            self.pila,
            self.tope_pila,
            self.pagina_tiempo,
            self.manijas,
            self.programas,
            self.entregadas,
            if self.con_registro_previo { "sí" } else { "no" },
            self.manija_canal
        );
        Ok(())
    }

    /// El proceso armado.
    pub(super) fn proceso(&self) -> &Arc<Proceso> {
        &self.proceso
    }

    /// Deshace lo armado sin arrancar: termina el proceso (que nunca corrió).
    pub(super) fn descartar(self, motivo: Error) {
        self.proceso.terminar(codigo_de_salida(motivo));
    }
}

/// Valida `inicio.elf` y arma su proceso, sin arrancarlo. Si algo falla, el
/// proceso a medio armar se termina y se devuelve el error.
pub(super) fn preparar(paquete: &Paquete<'_>) -> Result<Preparado, Error> {
    let archivo = paquete.nombre(0);
    let datos = paquete.contenido(0);
    // Sin hilo actual: como hasta ahora, la memoria de `inicio` no se carga a ningún grupo.
    preparar_imagen(datos, archivo, nombre_de_proceso(archivo), &tareas::grupo_raiz(), None, |proceso, hilo, espacio| {
        armar_entregas(paquete, proceso, hilo, espacio)
    })
}

/// Valida el ELF de un programa de `ProgramaCargar` y arma su proceso en
/// `grupo`, sin arrancarlo. `tomar` saca de la tabla del llamador las
/// manijas que se le entregan; se llama al final, cuando el ELF ya se validó
/// y el proceso está armado, para que un rechazo no le cueste las manijas.
pub(super) fn preparar_programa(
    datos: &[u8],
    nombre: &str,
    grupo: &Arc<Grupo>,
    tomar: impl FnOnce() -> Result<Vec<ManijaEnVuelo>, Error>,
) -> Result<Preparado, Error> {
    // La memoria del programa la paga su grupo, no el de quien lo carga.
    preparar_imagen(datos, nombre, nombre, grupo, Some(grupo.clone()), |proceso, hilo, espacio| {
        let entregadas = tomar()?;
        let mut lista: Vec<Entrega> = Vec::new();
        lista
            .try_reserve_exact(mensaje::MANIJAS_PROPIAS + entregadas.len())
            .map_err(|_| Error::SinMemoria)?;
        lista.push(Entrega::nueva(proceso.clone(), papel::PROCESO_PROPIO, 0, proceso.nombre()));
        lista.push(Entrega::nueva(hilo.clone(), papel::HILO_PROPIO, 0, hilo.nombre()));
        lista.push(Entrega::nueva(espacio.clone(), papel::ESPACIO_PROPIO, 0, ""));
        for (i, manija) in entregadas.into_iter().enumerate() {
            lista.push(Entrega::en_vuelo(manija, papel::ENTREGADA, i as u32));
        }
        Ok(lista)
    })
}

/// Valida un ELF y arma su proceso en `grupo`, sin arrancarlo. La memoria
/// de la imagen, la pila y los símbolos se carga a `cargo`. `entregas` arma
/// las manijas del mensaje inicial cuando el proceso, su hilo y su espacio ya
/// existen. Si algo falla, el proceso a medio armar se termina y se devuelve
/// el error.
fn preparar_imagen(
    datos: &[u8],
    archivo: &str,
    nombre: &str,
    grupo: &Arc<Grupo>,
    cargo: Option<Arc<Grupo>>,
    entregas: impl FnOnce(&Arc<Proceso>, &Arc<Hilo>, &Arc<Espacio>) -> Result<Vec<Entrega>, Error>,
) -> Result<Preparado, Error> {
    let elf = Elf::leer(datos).map_err(|e| imagen::invalido(archivo, format_args!("no es un ELF válido: {e}")))?;
    let plan = imagen::validar(&elf, archivo)?;
    let espacio = Espacio::nuevo(None)
        .inspect_err(|e| crate::error!("programas: no se pudo crear el espacio de «{nombre}»: {}", e.nombre()))?;
    let proceso = Proceso::nuevo(grupo, nombre, espacio.clone())
        .inspect_err(|e| crate::error!("programas: no se pudo crear el proceso «{nombre}»: {}", e.nombre()))?;
    armar(&plan, &proceso, &espacio, cargo, entregas).inspect_err(|&error| proceso.terminar(codigo_de_salida(error)))
}

/// Nombre del proceso: el del archivo sin `.elf`, recortado a `MAX_NOMBRE`
/// bytes sin partir un carácter.
pub(super) fn nombre_de_proceso(archivo: &str) -> &str {
    let nombre = archivo.strip_suffix(".elf").unwrap_or(archivo);
    let mut largo = nombre.len().min(MAX_NOMBRE);
    while !nombre.is_char_boundary(largo) {
        largo -= 1;
    }
    &nombre[..largo]
}

fn armar(
    plan: &Plan<'_>,
    proceso: &Arc<Proceso>,
    espacio: &Arc<Espacio>,
    cargo: Option<Arc<Grupo>>,
    entregas: impl FnOnce(&Arc<Proceso>, &Arc<Hilo>, &Arc<Espacio>) -> Result<Vec<Entrega>, Error>,
) -> Result<Preparado, Error> {
    let nombre = proceso.nombre();
    let imagen = armar_imagen(plan, proceso, espacio)?;
    let Imagen { hilo, base, entrada, pila, tope_pila, pagina_tiempo } = imagen;

    let entregas = armar_entregas(paquete, proceso, &hilo, espacio)?;
    let cantidad_manijas = entregas.len();
    let programas = entregas.iter().filter(|e| e.papel() == papel::PROGRAMA).count();
    let con_registro_previo = entregas.iter().any(|e| e.papel() == papel::REGISTRO_PREVIO);
    let bytes = mensaje::bytes(pagina_tiempo, base, &entregas)?;
    let manijas = mensaje::manijas(entregas)?;

    // Canal inicial: el extremo del programa entra en su tabla y el del núcleo
    // escribe el mensaje y se suelta (el programa ve `PAR_CERRADO`).
    let (extremo_nucleo, extremo_programa) = Canal::crear_par()
        .inspect_err(|e| crate::error!("programas: no se pudo crear el canal inicial de «{nombre}»: {}", e.nombre()))?;
    let derechos_canal = extremo_programa.derechos_por_defecto();
    let manija_canal = proceso
        .manijas()
        .agregar(extremo_programa, derechos_canal)
        .inspect_err(|e| crate::error!("programas: no se pudo dar a «{nombre}» la manija del canal inicial: {}", e.nombre()))?;
    extremo_nucleo
        .escribir_nucleo(bytes, manijas)
        .inspect_err(|e| crate::error!("programas: no se pudo escribir el mensaje inicial de «{nombre}»: {}", e.nombre()))?;
    drop(extremo_nucleo);

    Ok(Preparado {
        proceso: proceso.clone(),
        hilo,
        entrada,
        pila,
        tope_pila,
        manija_canal,
        base,
        tamano_imagen: plan.tamano_imagen,
        tamano_archivo: plan.datos().len() as u64,
        segmentos: plan.segmentos.len(),
        reubicaciones: plan.reubicaciones,
        pagina_tiempo,
        manijas: cantidad_manijas,
        programas,
        con_registro_previo,
    })
}

/// Arma en `proceso` la imagen validada por `plan`: segmentos en una base
/// aleatoria con sus reubicaciones, pila, página de tiempo, símbolos y el
/// hilo principal (sin arrancar). Lo comparten el primer programa y
/// `ProcesoCargar`.
pub(super) fn armar_imagen(plan: &Plan<'_>, proceso: &Arc<Proceso>, espacio: &Arc<Espacio>) -> Result<Imagen, Error> {
    let nombre = proceso.nombre();
    let base = elegir_base(plan.tamano_imagen, plan.alineacion).inspect_err(|_| {
        crate::error!(
            "programas: la imagen de «{nombre}» ({} bytes, alineación {:#x}) no cabe en el espacio de usuario",
            plan.tamano_imagen,
            plan.alineacion
        );
    })?;

    // Segmentos: un objeto anónimo por segmento con el contenido del archivo;
    // el resto (bss) queda en cero por demanda.
    let mut objetos: Vec<Arc<ObjetoMemoria>> = Vec::new();
    objetos.try_reserve_exact(plan.segmentos.len()).map_err(|_| Error::SinMemoria)?;
    for segmento in &plan.segmentos {
        let objeto = llenar_segmento(segmento, cargo.clone()).inspect_err(|e| {
            crate::error!(
                "programas: no se pudo llenar el segmento {:#x}..{:#x} de «{nombre}»: {}",
                segmento.direccion,
                segmento.fin_memoria,
                e.nombre()
            );
        })?;
        objetos.push(objeto);
    }

    // Reubicaciones, desde el núcleo y antes de mapear: ninguna página se ve
    // escribible y ejecutable, ni escribible antes de quedar de solo lectura.
    plan.recorrer_reubicaciones(|rela| {
        let (i, desplazamiento) = plan.ubicar(rela.desplazamiento).ok_or(Error::Interno)?;
        let objeto = objetos.get(i).ok_or(Error::Interno)?;
        let valor = base.wrapping_add(rela.sumando as u64);
        objeto.escribir(desplazamiento, &valor.to_le_bytes())
    })
    .inspect_err(|e| crate::error!("programas: no se pudieron aplicar las reubicaciones de «{nombre}»: {}", e.nombre()))?;

    for (segmento, objeto) in plan.segmentos.iter().zip(&objetos) {
        mapear_segmento(espacio, base, segmento, objeto, plan.relro).inspect_err(|e| {
            crate::error!(
                "programas: no se pudo mapear el segmento {:#x}..{:#x} de «{nombre}» en {:#x}: {}",
                segmento.direccion,
                segmento.fin_memoria,
                base + segmento.inicio,
                e.nombre()
            );
        })?;
    }
    drop(objetos);

    // Pila: el MiB entero mapeado de una vez en una dirección al azar, con una
    // página de guarda sin mapear a cada lado (`Espacio::mapear` sin `FIJA`).
    // Cubre el objeto desde el desplazamiento 0, así que `CRECE_ABAJO` no la
    // agranda: la marca como pila en `EspacioConsultar`.
    let objeto_pila = ObjetoMemoria::nueva_anonima_de(TAMANO_PILA, false, cargo.clone())?;
    let pila = espacio
        .mapear(
            mapeo::LEER | mapeo::ESCRIBIR | mapeo::CRECE_ABAJO,
            0,
            &objeto_pila,
            derechos::LEER | derechos::ESCRIBIR,
            0,
            TAMANO_PILA,
        )
        .inspect_err(|e| crate::error!("programas: no se pudo mapear la pila de «{nombre}»: {}", e.nombre()))?;
    drop(objeto_pila);
    let tope_pila = pila.checked_add(TAMANO_PILA).ok_or(Error::Interno)?;

    let pagina_tiempo = espacio
        .direccion_pagina_tiempo()
        .inspect_err(|e| crate::error!("programas: no se pudo mapear la página de tiempo de «{nombre}»: {}", e.nombre()))?;

    // Símbolos: copia del ELF completo, que solo lee la pantalla de fallos.
    let copia_elf = copiar_a_memoria(plan.datos(), cargo)
        .inspect_err(|e| crate::error!("programas: no se pudo copiar el ELF de «{nombre}» para sus símbolos: {}", e.nombre()))?;
    let simbolos = SimbolosPrograma { memoria: copia_elf, desplazamiento: 0, largo: plan.datos().len() as u64, base };
    let anteriores = proceso.simbolos().lock().replace(simbolos);
    drop(anteriores);

    let hilo = Hilo::nuevo(proceso, NOMBRE_HILO)
        .inspect_err(|e| crate::error!("programas: no se pudo crear el hilo de «{nombre}»: {}", e.nombre()))?;

    let entregas = entregas(proceso, &hilo, espacio)?;
    let cantidad_manijas = entregas.len();
    let programas = entregas.iter().filter(|e| e.papel() == papel::PROGRAMA).count();
    let entregadas = entregas.iter().filter(|e| e.papel() == papel::ENTREGADA).count();
    let con_registro_previo = entregas.iter().any(|e| e.papel() == papel::REGISTRO_PREVIO);
    let bytes = mensaje::bytes(pagina_tiempo, base, &entregas)?;
    let manijas = mensaje::manijas(entregas)?;

    // Canal inicial: el extremo del programa entra en su tabla y el del núcleo
    // escribe el mensaje y se suelta (el programa ve `PAR_CERRADO`).
    let (extremo_nucleo, extremo_programa) = Canal::crear_par()
        .inspect_err(|e| crate::error!("programas: no se pudo crear el canal inicial de «{nombre}»: {}", e.nombre()))?;
    let derechos_canal = extremo_programa.derechos_por_defecto();
    let manija_canal = proceso
        .manijas()
        .agregar(extremo_programa, derechos_canal)
        .inspect_err(|e| crate::error!("programas: no se pudo dar a «{nombre}» la manija del canal inicial: {}", e.nombre()))?;
    extremo_nucleo
        .escribir_nucleo_en_vuelo(bytes, manijas)
        .inspect_err(|e| crate::error!("programas: no se pudo escribir el mensaje inicial de «{nombre}»: {}", e.nombre()))?;
    drop(extremo_nucleo);

    let entrada = base.checked_add(plan.entrada).ok_or(Error::Interno)?;
    Ok(Preparado {
        proceso: proceso.clone(),
        hilo,
        entrada,
        pila,
        tope_pila,
        manija_canal,
        base,
        tamano_imagen: plan.tamano_imagen,
        tamano_archivo: plan.datos().len() as u64,
        segmentos: plan.segmentos.len(),
        reubicaciones: plan.reubicaciones,
        pagina_tiempo,
        manijas: cantidad_manijas,
        programas,
        entregadas,
        con_registro_previo,
    })
}

/// Base de carga al azar, uniforme entre todas las posiciones válidas:
/// múltiplo de `alineacion`, con la imagen entera dentro del espacio de
/// usuario y una página libre a cada lado.
fn elegir_base(tamano_imagen: u64, alineacion: u64) -> Result<u64, Error> {
    let primera = alinear_arriba(USUARIO_INICIO + PAGINA, alineacion).ok_or(Error::FueraDeRango)?;
    let ultima = USUARIO_FIN
        .checked_sub(PAGINA)
        .and_then(|tope| tope.checked_sub(tamano_imagen))
        .ok_or(Error::FueraDeRango)?;
    if ultima < primera {
        return Err(Error::FueraDeRango);
    }
    let posiciones = (ultima - primera) / alineacion + 1;
    Ok(primera + aleatorio_menor_que(posiciones) * alineacion)
}

/// Número al azar uniforme en `[0, n)`, con `n > 0`: descarta los valores de
/// la última vuelta incompleta de `n` para no favorecer a los primeros.
fn aleatorio_menor_que(n: u64) -> u64 {
    debug_assert!(n > 0);
    // 2^64 mod n: lo que sobra después de la última vuelta completa.
    let sobrante = (u64::MAX % n + 1) % n;
    let limite = 0u64.wrapping_sub(sobrante);
    loop {
        let valor = crate::azar::u64_aleatorio();
        if sobrante == 0 || valor < limite {
            return valor % n;
        }
    }
}

/// Objeto anónimo del tamaño del segmento en páginas, con su contenido.
fn llenar_segmento(segmento: &Segmento<'_>, cargo: Option<Arc<Grupo>>) -> Result<Arc<ObjetoMemoria>, Error> {
    let objeto = ObjetoMemoria::nueva_anonima_de(segmento.largo(), false, cargo)?;
    if !segmento.contenido.is_empty() {
        objeto.escribir(segmento.desplazamiento_contenido(), segmento.contenido)?;
    }
    Ok(objeto)
}

/// Mapea un segmento en `base` con sus permisos. Un segmento escribible se
/// parte alrededor de las páginas de `PT_GNU_RELRO`, que quedan de solo
/// lectura; los derechos con que se mapea cada parte son sus máximos, así que
/// el programa no puede volver a hacer escribible su texto ni su RELRO.
fn mapear_segmento(
    espacio: &Espacio,
    base: u64,
    segmento: &Segmento<'_>,
    objeto: &Arc<ObjetoMemoria>,
    relro: Option<(u64, u64)>,
) -> Result<(), Error> {
    let (desde_relro, hasta_relro) = match relro {
        Some((inicio, fin)) if segmento.permisos & mapeo::ESCRIBIR != 0 => {
            let desde = inicio.clamp(segmento.inicio, segmento.fin);
            (desde, fin.clamp(desde, segmento.fin))
        }
        _ => (segmento.fin, segmento.fin),
    };
    let partes = [
        (segmento.inicio, desde_relro, segmento.permisos),
        (desde_relro, hasta_relro, mapeo::LEER),
        (hasta_relro, segmento.fin, segmento.permisos),
    ];
    for (desde, hasta, permisos) in partes {
        if hasta <= desde {
            continue;
        }
        let direccion = base.checked_add(desde).ok_or(Error::Interno)?;
        espacio.mapear(
            mapeo::FIJA | permisos,
            direccion,
            objeto,
            derechos_maximos(permisos),
            desde - segmento.inicio,
            hasta - desde,
        )?;
    }
    Ok(())
}

/// Derechos de memoria que dejan como máximo los permisos `permisos`
/// (lectura siempre).
fn derechos_maximos(permisos: u32) -> u32 {
    let mut d = derechos::LEER;
    if permisos & mapeo::ESCRIBIR != 0 {
        d |= derechos::ESCRIBIR;
    }
    if permisos & mapeo::EJECUTAR != 0 {
        d |= derechos::EJECUTAR;
    }
    d
}

/// Copia `datos` (no vacío) en una memoria anónima nueva cargada a `cargo`.
fn copiar_a_memoria(datos: &[u8], cargo: Option<Arc<Grupo>>) -> Result<Arc<ObjetoMemoria>, Error> {
    if datos.is_empty() {
        return Err(Error::ArgumentoInvalido);
    }
    let memoria = ObjetoMemoria::nueva_anonima_de(datos.len() as u64, false, cargo)?;
    memoria.escribir(0, datos)?;
    Ok(memoria)
}

/// Las manijas iniciales de `inicio`, en orden: proceso, hilo, espacio, grupo
/// raíz, recurso raíz, registro previo (si sobrevivió) y cada otro archivo del
/// paquete como memoria de solo lectura con su nombre y su índice.
fn armar_entregas(
    paquete: &Paquete<'_>,
    proceso: &Arc<Proceso>,
    hilo: &Arc<Hilo>,
    espacio: &Arc<Espacio>,
) -> Result<Vec<Entrega>, Error> {
    let mut lista: Vec<Entrega> = Vec::new();
    lista.try_reserve_exact(mensaje::MAX_ENTREGAS).map_err(|_| Error::SinMemoria)?;
    lista.push(Entrega::nueva(proceso.clone(), papel::PROCESO_PROPIO, 0, proceso.nombre()));
    lista.push(Entrega::nueva(hilo.clone(), papel::HILO_PROPIO, 0, hilo.nombre()));
    lista.push(Entrega::nueva(espacio.clone(), papel::ESPACIO_PROPIO, 0, ""));
    lista.push(Entrega::nueva(tareas::grupo_raiz(), papel::GRUPO_RAIZ, 0, ""));
    lista.push(Entrega::nueva(Recurso::raiz(), papel::RECURSO_RAIZ, 0, ""));
    if let Some(previo) = crate::registro::registro_previo()
        && !previo.is_empty()
    {
        let memoria = copiar_a_memoria(previo, None)
            .inspect_err(|e| crate::error!("programas: no se pudo copiar el registro del arranque anterior: {}", e.nombre()))?;
        lista.push(Entrega::solo_lectura(memoria, papel::REGISTRO_PREVIO, 0, ""));
    }
    for i in 1..paquete.cantidad() {
        let archivo = paquete.nombre(i);
        let memoria = copiar_a_memoria(paquete.contenido(i), None)
            .inspect_err(|e| crate::error!("programas: no se pudo copiar «{archivo}» del paquete de arranque: {}", e.nombre()))?;
        lista.push(Entrega::solo_lectura(memoria, papel::PROGRAMA, i as u32, archivo));
    }
    Ok(lista)
}
