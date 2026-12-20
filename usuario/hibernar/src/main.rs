//! Servicio `hibernar`: escribe la imagen de hibernación (S4) en la partición
//! GPT de hibernación de Nuvarok y entra a S4.
//!
//! Recibe en su mensaje inicial el canal de control (`entrega::CONTROL`), un
//! recurso con la parte `Hibernacion` (`entrega::HIBERNACION`) y una conexión
//! con todos los derechos con el servicio `disco` (`entrega::DISCO`). Atiende
//! por canales (protocolo en `lib.rs`).
//!
//! # Hibernar (orden de la declaración `hibernacion`)
//! 1. Busca en los discos, solo leyendo la GPT, la partición de tipo
//!    `comun::hibernacion::GUID_PARTICION`. Sin partición responde
//!    `NoEncontrado` y no toca nada. Con ella responde «aceptada» y sigue.
//! 2. `HibernacionPreparar` con su capacidad, dejando sin congelar a los
//!    procesos de `NO_CONGELAR` (el servicio de disco y quien lo hospede); el
//!    núcleo nunca congela a quien llama.
//! 3. Borra la firma vieja de la página 0 de la partición (escritura con FUA):
//!    una imagen a medias nunca queda con una firma válida, ni la de antes.
//! 4. Lee la imagen con `HibernacionLeer` desde la página 1 y la escribe en la
//!    partición por `ESCRIBIR_MEMORIA` en tramos de `BUFER`; vacía la caché.
//! 5. Lee la página 0 (el encabezado), la valida, la escribe y vacía otra vez;
//!    vuelve a leerla del disco y la compara.
//! 6. `HibernacionTerminar(ENTRAR)`. Si vuelve, falló.
//!
//! Ante cualquier falla después de `TOMADA`: si ya escribió (o intentó
//! escribir) el encabezado, borra la firma de la página 0; cancela
//! (`HibernacionTerminar(CANCELAR)`, que descongela todo) y escribe en
//! pantalla el error completo: el paso, la operación, el error, la partición,
//! lo escrito y los últimos errores del disco (D-035).
//!
//! Si `HibernacionPreparar` vuelve con `RESTAURADA`, la máquina se restauró
//! desde la imagen: lo dice en pantalla y no escribe nada.
//!
//! Declaración: `docs/declaraciones/hibernar.md`.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use comun::hibernacion::{Encabezado, GUID_PARTICION, PAGINA, PAGINA_USIZE};
use nv::canal::Peticion;
use nv::consola::color;
use nv::interfaz::{
    ElementoEspera, InfoHibernacion, MAX_PROCESOS_HIBERNACION, PLAZO_INFINITO, PeticionHibernacion, TipoObjeto, derechos,
    estado_hibernacion, mapeo, modo_hibernacion, papel, senales,
};
use nv::tiempo::Duracion;
use nv::{Canal, Error, Inicio, Manija, Memoria, Recurso, eprintln, println};

use disco::{Objetivo, tipo_disco};
use hibernar::{Estado, Particion, bytes_de, entrega, fase, fijar_texto, orden};

nv::programa!(principal);

/// Bytes que se leen de la imagen y se escriben en el disco por tramo.
const BUFER: usize = 4 << 20;
/// Conexiones a la vez (la de control y las de `CONECTAR`).
const MAX_CLIENTES: usize = 8;
/// Peticiones seguidas de un mismo cliente antes de mirar lo demás.
const PETICIONES_POR_VUELTA: usize = 16;
/// Cuánto se espera cada respuesta del servicio de disco (un vaciado puede
/// tardar 60 s en el servicio).
const ESPERA_DISCO: Duracion = Duracion::desde_s(120);
/// Pausa tras un error inesperado de la espera.
const PAUSA_TRAS_ERROR: Duracion = Duracion::desde_ms(100);

/// Un fallo con todo lo que se sabe de él.
struct Fallo {
    fase: u64,
    operacion: String,
    error: Error,
}

fn fallo(fase_actual: u64, operacion: impl Into<String>, error: Error) -> Fallo {
    Fallo { fase: fase_actual, operacion: operacion.into(), error }
}

struct Servicio {
    recurso: Recurso,
    disco: disco::Cliente,
    /// El 0 es la conexión de control.
    clientes: Vec<Canal>,
    /// Procesos que no se congelan (con su id, para no repetirlos).
    no_congelar: Vec<(u64, Manija)>,
    estado: Estado,
    memoria: Memoria,
    /// Dirección donde quedó mapeada `memoria` (`BUFER` bytes).
    bufer: usize,
}

fn principal(mut inicio: Inicio) -> i64 {
    let control = inicio
        .tomar_papel(papel::CANAL, Some(entrega::CONTROL))
        .filter(|m| m.tipo == Some(TipoObjeto::Canal))
        .map(|m| Canal::desde_manija(m.manija));
    let recurso = inicio
        .tomar_papel(papel::RECURSO, Some(entrega::HIBERNACION))
        .filter(|m| m.tipo == Some(TipoObjeto::Recurso))
        .map(|m| Recurso::desde_manija(m.manija));
    let con_disco = inicio
        .tomar_papel(papel::CANAL, Some(entrega::DISCO))
        .filter(|m| m.tipo == Some(TipoObjeto::Canal))
        .map(|m| Canal::desde_manija(m.manija));
    let (Some(control), Some(recurso), Some(con_disco)) = (control, recurso, con_disco) else {
        eprintln!(
            "hibernar: no arranca: faltan el canal de control (papel::CANAL «{}»), el recurso de hibernación (papel::RECURSO «{}») o la conexión con el servicio de disco (papel::CANAL «{}»)",
            entrega::CONTROL,
            entrega::HIBERNACION,
            entrega::DISCO
        );
        return -(Error::NoEncontrado as i64);
    };
    let memoria = match Memoria::crear(BUFER as u64) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("hibernar: no arranca: MemoriaCrear({} bytes) falló: {} ({:?})", BUFER, e.nombre(), e);
            return -(e as i64);
        }
    };
    let bufer = match nv::memoria::mapear(&memoria, 0, BUFER, mapeo::LEER | mapeo::ESCRIBIR) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("hibernar: no arranca: EspacioMapear del búfer falló: {} ({:?})", e.nombre(), e);
            return -(e as i64);
        }
    };
    let mut disco = disco::Cliente::nuevo(con_disco);
    disco.espera = ESPERA_DISCO;
    let mut servicio = Servicio {
        recurso,
        disco,
        clientes: Vec::new(),
        no_congelar: Vec::new(),
        estado: Estado { con_disco: 1, ..Estado::default() },
        memoria,
        bufer,
    };
    servicio.clientes.push(control);
    servicio.atender()
}

fn elemento(manija: &Manija, senales_pedidas: u32) -> ElementoEspera {
    ElementoEspera { manija: manija.en_bruto(), senales: senales_pedidas, observadas: 0, _relleno: 0 }
}

impl Servicio {
    /// El búfer mapeado.
    fn bufer(&mut self) -> &mut [u8] {
        // SEGURIDAD: `bufer` es un mapeo propio de lectura y escritura de
        // `BUFER` bytes de `memoria`, que vive (y no se desmapea) mientras viva
        // el servicio; el `&mut self` impide dos préstamos a la vez.
        unsafe { core::slice::from_raw_parts_mut(self.bufer as *mut u8, BUFER) }
    }

    // --- Ciclo -----------------------------------------------------------------------------

    fn atender(&mut self) -> ! {
        let mut elementos: Vec<ElementoEspera> = Vec::new();
        loop {
            elementos.clear();
            for canal in &self.clientes {
                elementos.push(elemento(canal, senales::LEGIBLE | senales::PAR_CERRADO));
            }
            let resultado = if elementos.is_empty() {
                nv::llamada::dormir(PLAZO_INFINITO)
            } else {
                nv::llamada::objeto_esperar_varios(&mut elementos, PLAZO_INFINITO).map(|_| ())
            };
            match resultado {
                Ok(()) | Err(Error::PlazoVencido) | Err(Error::Interrumpido) => {}
                Err(e) => {
                    eprintln!("hibernar: la espera falló: {} ({:?})", e.nombre(), e);
                    let _ = nv::llamada::dormir(nv::tiempo::plazo_en(PAUSA_TRAS_ERROR));
                    continue;
                }
            }
            for i in (0..elementos.len()).rev() {
                if elementos[i].observadas & (senales::LEGIBLE | senales::PAR_CERRADO) != 0 && i < self.clientes.len() {
                    self.atender_cliente(i);
                }
            }
        }
    }

    fn atender_cliente(&mut self, i: usize) {
        for _ in 0..PETICIONES_POR_VUELTA {
            let peticion = match self.clientes[i].leer_peticion() {
                Ok(p) => p,
                Err(Error::DebeEsperar) => return,
                Err(Error::ParCerrado) => {
                    self.clientes.remove(i);
                    return;
                }
                Err(_) => continue,
            };
            let id = peticion.id;
            let es_hibernar = hibernar::leer_peticion(&peticion.datos).map(|(o, _, _)| o) == Some(orden::HIBERNAR);
            let (resultado, extra, particion) = self.resolver(peticion, i == 0);
            let bytes = hibernar::respuesta(resultado, &extra);
            let cerrado = matches!(self.clientes[i].responder(id, &bytes), Err(Error::ParCerrado));
            // La hibernación va después de responder: quien la pidió debe
            // poder seguir leyendo sus eventos de energía (conformidad).
            if es_hibernar && let Some(p) = particion {
                self.hibernar(&p);
            }
            if cerrado {
                if i < self.clientes.len() {
                    self.clientes.remove(i);
                }
                return;
            }
        }
    }

    /// Resuelve una petición: resultado, bytes extra y, para `HIBERNAR`
    /// aceptada, la partición donde se escribirá.
    fn resolver(&mut self, peticion: Peticion, es_control: bool) -> (Result<u64, Error>, Vec<u8>, Option<Particion>) {
        let Some((orden_pedida, _a, _b)) = hibernar::leer_peticion(&peticion.datos) else {
            return (Err(Error::FormatoInvalido), Vec::new(), None);
        };
        let mut manijas = peticion.manijas;
        let con_manija = matches!(orden_pedida, orden::NO_CONGELAR | orden::CONECTAR);
        if con_manija != (manijas.len() == 1) {
            return (Err(Error::ArgumentoInvalido), Vec::new(), None);
        }
        match orden_pedida {
            orden::BUSCAR => match self.buscar() {
                Ok(p) => (Ok(0), bytes_de(&p).to_vec(), None),
                Err(e) => (Err(e), Vec::new(), None),
            },
            orden::HIBERNAR => {
                self.estado.pedidas += 1;
                match self.buscar() {
                    Ok(p) => (Ok(0), Vec::new(), Some(p)),
                    Err(e) => {
                        if e != Error::NoEncontrado {
                            self.anotar_fallo(&fallo(fase::BUSCANDO, "buscar la partición de hibernación", e), None);
                        } else {
                            self.estado.ultimo_resultado = -(e as i64);
                            self.estado.fase_fallo = fase::BUSCANDO;
                        }
                        (Err(e), Vec::new(), None)
                    }
                }
            }
            orden::ESTADO => {
                let mut e = self.estado;
                e.no_congelar = self.no_congelar.len() as u64;
                (Ok(0), bytes_de(&e).to_vec(), None)
            }
            orden::NO_CONGELAR => {
                let recibida = manijas.remove(0);
                let resultado = if !es_control {
                    Err(Error::SinDerechos)
                } else if recibida.tipo != Some(TipoObjeto::Proceso) {
                    Err(Error::TipoIncorrecto)
                } else if recibida.derechos & derechos::LEER == 0 {
                    Err(Error::SinDerechos)
                } else {
                    match recibida.manija.info() {
                        Err(e) => Err(e),
                        Ok(info) if self.no_congelar.iter().any(|(id, _)| *id == info.id) => Ok(self.no_congelar.len() as u64),
                        Ok(_) if self.no_congelar.len() >= MAX_PROCESOS_HIBERNACION => Err(Error::SinRecursos),
                        Ok(info) => {
                            self.no_congelar.push((info.id, recibida.manija));
                            Ok(self.no_congelar.len() as u64)
                        }
                    }
                };
                (resultado, Vec::new(), None)
            }
            orden::CONECTAR => {
                let recibida = manijas.remove(0);
                let resultado = if recibida.tipo != Some(TipoObjeto::Canal) {
                    Err(Error::TipoIncorrecto)
                } else if self.clientes.len() >= MAX_CLIENTES {
                    Err(Error::SinRecursos)
                } else {
                    self.clientes.push(Canal::desde_manija(recibida.manija));
                    Ok(0)
                };
                (resultado, Vec::new(), None)
            }
            _ => (Err(Error::NoSoportado), Vec::new(), None),
        }
    }

    // --- Buscar la partición -----------------------------------------------------------------

    /// La primera partición de tipo `GUID_PARTICION` de los discos ATA. Solo
    /// lee la tabla GPT de cada disco (lo hace el servicio de disco).
    fn buscar(&mut self) -> Result<Particion, Error> {
        let discos = self.disco.listar()?;
        let tipo = GUID_PARTICION.bytes();
        let mut hallada: Option<Particion> = None;
        let mut revisados = 0u32;
        for d in discos.iter().filter(|d| d.tipo == tipo_disco::ATA) {
            revisados += 1;
            let (_, particiones) = match self.disco.particiones(d.indice) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!(
                        "hibernar: no se pudo leer la tabla GPT del disco {} ({}): {} ({:?}); se sigue con los demás",
                        d.indice,
                        d.modelo(),
                        e.nombre(),
                        e
                    );
                    continue;
                }
            };
            for p in particiones.iter().filter(|p| p.tipo == tipo) {
                match &mut hallada {
                    Some(h) => h.otras += 1,
                    None => {
                        let mut h = Particion {
                            disco: d.indice,
                            indice: p.indice,
                            sector: d.tamano_sector,
                            primer_lba: p.primer_lba,
                            ultimo_lba: p.ultimo_lba,
                            capacidad: p.sectores().saturating_mul(u64::from(d.tamano_sector)),
                            ..Particion::default()
                        };
                        fijar_texto(&mut h.modelo, d.modelo());
                        fijar_texto(&mut h.nombre, p.nombre());
                        hallada = Some(h);
                    }
                }
            }
        }
        let mut h = hallada.ok_or(Error::NoEncontrado)?;
        h.discos_revisados = revisados;
        Ok(h)
    }

    // --- Hibernar ------------------------------------------------------------------------------

    fn hibernar(&mut self, p: &Particion) {
        self.estado.intentadas += 1;
        self.estado.bytes_escritos = 0;
        self.estado.fase_fallo = fase::REPOSO;
        self.estado.fase = fase::PREPARANDO;
        println!(
            "hibernar: partición {} del disco {} ({}), «{}», {} MiB; preparando la instantánea",
            p.indice,
            p.disco,
            p.modelo(),
            p.nombre(),
            p.capacidad >> 20
        );
        let manijas: Vec<u32> = self.no_congelar.iter().map(|(_, m)| m.en_bruto()).collect();
        let peticion = PeticionHibernacion {
            capacidad: p.capacidad,
            procesos: manijas.as_ptr() as u64,
            cantidad_procesos: manijas.len() as u32,
            _relleno: 0,
        };
        let info = match self.recurso.hibernacion_preparar(&peticion) {
            Ok(i) => i,
            Err(e) => {
                // El núcleo ya dejó todo descongelado; nada se escribió.
                self.anotar_fallo(&fallo(fase::PREPARANDO, "HibernacionPreparar", e), Some(p));
                self.estado.fase = fase::REPOSO;
                return;
            }
        };
        if info.estado == estado_hibernacion::RESTAURADA {
            self.estado.restauradas += 1;
            self.estado.ultimo_resultado = hibernar::RESULTADO_RESTAURADA;
            self.estado.fase = fase::REPOSO;
            println!(
                "{}hibernar: la máquina se restauró desde la imagen de la partición {} del disco {}; todo descongelado ({} procesos, {} hilos){}",
                color::VERDE_VIVO,
                p.indice,
                p.disco,
                info.procesos_congelados,
                info.hilos_congelados,
                color::REINICIAR
            );
            return;
        }
        if info.estado != estado_hibernacion::TOMADA {
            let f = fallo(fase::PREPARANDO, format!("HibernacionPreparar devolvió el estado desconocido {}", info.estado), Error::FormatoInvalido);
            self.cancelar(p, false, &f);
            return;
        }
        self.estado.identificador = info.identificador;
        println!(
            "hibernar: instantánea {:#x} tomada: {} MiB ({} páginas de datos, {} de índice), {} procesos y {} hilos congelados, CPU detenidas {} ms",
            info.identificador,
            info.bytes_totales >> 20,
            info.paginas_datos,
            info.paginas_indice,
            info.procesos_congelados,
            info.hilos_congelados,
            info.detenido_ns / 1_000_000
        );
        let mut encabezado_tocado = false;
        let resultado = self.escribir_imagen(p, &info, &mut encabezado_tocado);
        if let Err(f) = resultado {
            self.cancelar(p, encabezado_tocado, &f);
            return;
        }
        self.estado.fase = fase::ENTRANDO;
        println!(
            "hibernar: imagen escrita y comprobada ({} MiB); entrando a S4",
            self.estado.bytes_escritos >> 20
        );
        let e = match self.recurso.hibernacion_terminar(modo_hibernacion::ENTRAR) {
            Ok(()) => Error::Interno,
            Err(e) => e,
        };
        // ENTRAR no vuelve si funciona.
        let f = fallo(fase::ENTRANDO, "HibernacionTerminar(ENTRAR)", e);
        self.cancelar(p, true, &f);
    }

    /// Lee la imagen con `HibernacionLeer` y la escribe en la partición en
    /// el orden de la declaración. `encabezado_tocado` queda en `true` desde
    /// que se pide escribir la página 0 con la imagen nueva.
    fn escribir_imagen(&mut self, p: &Particion, info: &InfoHibernacion, encabezado_tocado: &mut bool) -> Result<(), Fallo> {
        let sector = u64::from(p.sector);
        if sector == 0 || !sector.is_power_of_two() || sector > PAGINA {
            return Err(fallo(
                fase::ESCRIBIENDO_DATOS,
                format!("sector de {} bytes: la imagen va en páginas de {} bytes", sector, PAGINA),
                Error::NoSoportado,
            ));
        }
        let total = info.bytes_totales;
        if total > p.capacidad || total < 2 * PAGINA || total % PAGINA != 0 {
            return Err(fallo(
                fase::PREPARANDO,
                format!("la imagen mide {} bytes y la partición {}", total, p.capacidad),
                Error::FueraDeRango,
            ));
        }
        let objetivo = Objetivo::particion(p.disco, p.indice);

        // La firma vieja fuera, antes de escribir nada más.
        self.estado.fase = fase::BORRANDO_FIRMA;
        let ceros = [0u8; PAGINA_USIZE];
        self.disco
            .escribir(objetivo, 0, &ceros, true)
            .map_err(|e| fallo(fase::BORRANDO_FIRMA, "ESCRIBIR página 0 en ceros (FUA)", e))?;

        // Índice y datos (páginas 1 en adelante).
        self.estado.fase = fase::ESCRIBIENDO_DATOS;
        let mut desde = PAGINA;
        while desde < total {
            let largo = ((total - desde) as usize).min(BUFER);
            self.leer_imagen(desde, largo)?;
            self.disco
                .escribir_memoria(objetivo, desde / sector, &self.memoria, 0, largo as u32, false)
                .map_err(|e| {
                    fallo(
                        fase::ESCRIBIENDO_DATOS,
                        format!("ESCRIBIR_MEMORIA de {} bytes en el byte {} de la partición", largo, desde),
                        e,
                    )
                })?;
            desde += largo as u64;
            self.estado.bytes_escritos = desde - PAGINA;
        }
        self.estado.fase = fase::VACIANDO_DATOS;
        self.disco.vaciar(p.disco).map_err(|e| fallo(fase::VACIANDO_DATOS, "VACIAR tras los datos", e))?;

        // El encabezado, al final.
        self.estado.fase = fase::ESCRIBIENDO_ENCABEZADO;
        self.leer_imagen(0, PAGINA_USIZE)?;
        let mut pagina0 = [0u8; PAGINA_USIZE];
        pagina0.copy_from_slice(&self.bufer()[..PAGINA_USIZE]);
        let e = Encabezado::leer(&pagina0)
            .ok_or_else(|| fallo(fase::ESCRIBIENDO_ENCABEZADO, "leer el encabezado de la imagen", Error::FormatoInvalido))?;
        if let Err(f) = e.validar(p.capacidad) {
            return Err(fallo(
                fase::ESCRIBIENDO_ENCABEZADO,
                format!("el encabezado de la imagen no vale: {} ({:?})", f.descripcion(), f),
                Error::FormatoInvalido,
            ));
        }
        if e.identificador != info.identificador || e.bytes_totales != total {
            return Err(fallo(
                fase::ESCRIBIENDO_ENCABEZADO,
                format!(
                    "el encabezado (imagen {:#x}, {} bytes) no es el de la instantánea ({:#x}, {} bytes)",
                    e.identificador, e.bytes_totales, info.identificador, total
                ),
                Error::FormatoInvalido,
            ));
        }
        *encabezado_tocado = true;
        self.disco
            .escribir_memoria(objetivo, 0, &self.memoria, 0, PAGINA_USIZE as u32, false)
            .map_err(|e| fallo(fase::ESCRIBIENDO_ENCABEZADO, "ESCRIBIR_MEMORIA de la página 0", e))?;
        self.estado.bytes_escritos = total;
        self.estado.fase = fase::VACIANDO_ENCABEZADO;
        self.disco.vaciar(p.disco).map_err(|e| fallo(fase::VACIANDO_ENCABEZADO, "VACIAR tras el encabezado", e))?;

        // Se vuelve a leer del disco y se compara.
        self.estado.fase = fase::COMPROBANDO_ENCABEZADO;
        let mut leida = [0u8; PAGINA_USIZE];
        self.disco
            .leer(objetivo, 0, &mut leida)
            .map_err(|e| fallo(fase::COMPROBANDO_ENCABEZADO, "LEER la página 0 escrita", e))?;
        if leida != pagina0 {
            let primero = leida.iter().zip(pagina0.iter()).position(|(a, b)| a != b).unwrap_or(0);
            return Err(fallo(
                fase::COMPROBANDO_ENCABEZADO,
                format!("la página 0 leída del disco difiere de la escrita desde el byte {}", primero),
                Error::Hardware,
            ));
        }
        Ok(())
    }

    /// Llena `largo` bytes del búfer con la imagen desde `desde`.
    fn leer_imagen(&mut self, desde: u64, largo: usize) -> Result<(), Fallo> {
        let recurso = self.recurso.en_bruto();
        let fase_actual = self.estado.fase;
        let bufer = self.bufer();
        let mut hecho = 0usize;
        while hecho < largo {
            let n = nv::llamada::hibernacion_leer(recurso, desde + hecho as u64, &mut bufer[hecho..largo]).map_err(|e| {
                fallo(fase_actual, format!("HibernacionLeer en el byte {} de la imagen", desde + hecho as u64), e)
            })?;
            if n == 0 {
                return Err(fallo(
                    fase_actual,
                    format!("la imagen terminó en el byte {} y se esperaban {}", desde + hecho as u64, desde + largo as u64),
                    Error::FormatoInvalido,
                ));
            }
            hecho += n;
        }
        Ok(())
    }

    /// Tras un fallo con la imagen tomada: borra la firma si hace falta,
    /// cancela (descongela todo) y lo muestra completo.
    fn cancelar(&mut self, p: &Particion, encabezado_tocado: bool, f: &Fallo) {
        self.estado.fase = fase::CANCELANDO;
        let mut borrado: Option<Result<(), Error>> = None;
        if encabezado_tocado {
            let objetivo = Objetivo::particion(p.disco, p.indice);
            let ceros = [0u8; PAGINA_USIZE];
            let r = self.disco.escribir(objetivo, 0, &ceros, true).and_then(|()| self.disco.vaciar(p.disco));
            borrado = Some(r);
        }
        let cancelado = self.recurso.hibernacion_terminar(modo_hibernacion::CANCELAR);
        self.anotar_fallo(f, Some(p));
        match borrado {
            Some(Ok(())) => eprintln!("hibernar: la firma de la página 0 de la partición quedó borrada"),
            Some(Err(e)) => eprintln!(
                "{}hibernar: NO se pudo borrar la firma de la página 0 de la partición: {} ({:?}); el próximo arranque podría restaurar esta imagen vieja{}",
                color::ROJO_VIVO,
                e.nombre(),
                e,
                color::REINICIAR
            ),
            None => {}
        }
        match cancelado {
            Ok(()) => eprintln!("hibernar: imagen cancelada; todo descongelado"),
            Err(e) => eprintln!(
                "{}hibernar: HibernacionTerminar(CANCELAR) falló: {} ({:?}); si el núcleo no la canceló, los procesos siguen congelados hasta que este servicio termine{}",
                color::ROJO_VIVO,
                e.nombre(),
                e,
                color::REINICIAR
            ),
        }
        self.estado.fase = fase::REPOSO;
    }

    /// Anota el fallo en el estado y lo escribe en pantalla completo.
    fn anotar_fallo(&mut self, f: &Fallo, p: Option<&Particion>) {
        self.estado.fase_fallo = f.fase;
        self.estado.ultimo_resultado = -(f.error as i64);
        eprintln!(
            "{}hibernar: falló al {}: {}: {} ({:?}){}",
            color::ROJO_VIVO,
            fase::nombre(f.fase),
            f.operacion,
            f.error.nombre(),
            f.error,
            color::REINICIAR
        );
        if let Some(p) = p {
            eprintln!(
                "hibernar:   partición {} del disco {} ({}), «{}»: LBA {}..={} de {} bytes, {} MiB; imagen {:#x}; escritos {} bytes",
                p.indice,
                p.disco,
                p.modelo(),
                p.nombre(),
                p.primer_lba,
                p.ultimo_lba,
                p.sector,
                p.capacidad >> 20,
                self.estado.identificador,
                self.estado.bytes_escritos
            );
            if f.fase >= fase::BORRANDO_FIRMA {
                match self.disco.errores(p.disco) {
                    Ok(t) if !t.is_empty() => {
                        for renglon in t.lines() {
                            eprintln!("hibernar:   disco: {}", renglon);
                        }
                    }
                    Ok(_) => {}
                    Err(e) => eprintln!("hibernar:   no se pudieron leer los errores del disco: {} ({:?})", e.nombre(), e),
                }
            }
        }
    }
}
