//! Cargador UEFI de Nuvarok (`BOOTX64.EFI`).
//!
//! Primero busca una imagen de hibernación y, si la hay, restaura el sistema
//! (`hibernacion`). Si no, lee el núcleo y los programas del volumen desde el que arrancó, los coloca
//! en memoria con posiciones aleatorias, arma las tablas de páginas, sale del
//! firmware y salta al núcleo con la dirección de `InfoArranque` en RDI.
//! Muestra cada paso en pantalla desde el primer instante; si algo falla,
//! muestra el error completo en rojo y se detiene sin reiniciar (D-035).

#![no_std]
#![no_main]

#[macro_use]
mod uefi;
#[macro_use]
mod pantalla;
mod archivos;
mod azar;
mod cargar;
mod cpu;
mod ejecucion;
mod fallo;
mod hibernacion;
mod memoria;
mod paginas;
mod tpm;

use archivos::{Archivo, Entrada, Leido};
use azar::Azar;
use comun::arranque::disposicion::{
    MAPA_DIRECTO_MIN, MAPA_DIRECTO_POSICIONES, PANTALLA_TEMPRANA, ZONA_NUCLEO_INICIO,
};
use comun::arranque::{
    pat, InfoArranque, Programa, RegionMemoria, TipoRegion, FIRMA_INFO, LARGO_NOMBRE, LARGO_OPCIONES, MAX_PROGRAMAS,
    VERSION_INFO,
};
use comun::elf::{Elf, PT_LOAD};
use core::convert::Infallible;
use core::mem::size_of;
use core::panic::PanicInfo;
use fallo::{Causa, Fallo};
use memoria::Regiones;
use paginas::{Constructor, GIB};
use uefi::*;

/// Tamaño de la pila inicial del núcleo.
const PILA_BYTES: u64 = 64 * 1024;
/// Tamaño de la región persistente: el registro (primer MiB) y el volcado de
/// memoria del último fallo del núcleo (el resto).
const REGISTRO_PAGINAS: usize = 4096;
/// Tamaño mínimo de la región persistente si no cabe la completa: solo el
/// registro, sin volcado.
const REGISTRO_PAGINAS_MINIMO: usize = 256;
/// Direcciones donde se intenta reservar el registro persistente.
const DIRECCIONES_REGISTRO: [u64; 3] = [0x0F00_0000, 0x1F00_0000, 0x3F00_0000];
/// Páginas de la rutina de salto que se mapean en identidad.
const PAGINAS_DEL_SALTO: u64 = 2;

/// Punto de entrada que llama el firmware.
#[unsafe(no_mangle)]
pub extern "efiapi" fn efi_main(imagen: Manija, sistema: *mut TablaSistema) -> Estado {
    let tsc_inicio = cpu::leer_tsc();
    // SEGURIDAD: `imagen` y `sistema` son los argumentos que el firmware da a la imagen.
    match unsafe { arrancar(imagen, sistema, tsc_inicio) } {
        Err(fallo) => pantalla::mostrar_fallo(&fallo),
        Ok(nunca) => match nunca {},
    }
}

#[panic_handler]
fn panico(info: &PanicInfo<'_>) -> ! {
    imprimirln!();
    imprimirln!("\x1b[91m=== PÁNICO DEL CARGADOR ===\x1b[0m");
    imprimirln!("\x1b[91m{}\x1b[0m", info);
    imprimirln!("\x1b[91mEl cargador se detiene aquí. No se reinicia.\x1b[0m");
    cpu::detener()
}

fn si_no(valor: bool) -> &'static str {
    if valor { "sí" } else { "no" }
}

/// Lo leído del volumen de arranque.
struct Paquete {
    nucleo: Leido,
    programas: [Programa; MAX_PROGRAMAS],
    cantidad: usize,
    opciones: [u8; LARGO_OPCIONES],
    particion: [u8; 16],
}

/// # Seguridad
/// Los argumentos son los de `efi_main`.
unsafe fn arrancar(imagen: Manija, sistema: *mut TablaSistema, tsc_inicio: u64) -> Result<Infallible, Fallo> {
    pantalla::registrar_sistema(sistema);
    // SEGURIDAD: lo garantiza quien llama.
    let firmware = unsafe { Firmware::nuevo(imagen, sistema) }
        .ok_or(Fallo::mensaje("Inicio", "el firmware entregó una tabla del sistema inválida"))?;
    let perro = firmware.desactivar_perro_guardian();
    pantalla::iniciar(&firmware)?;

    paso!("Perro guardián del firmware");
    match perro {
        Ok(()) => hecho!("desactivado"),
        Err(e) => aviso!("no se pudo desactivar ({})", nombre_estado(e)),
    }

    paso!("Comprobando la CPU");
    if let Some(falta) = cpu::falta_indispensable() {
        return Err(Fallo::mensaje("Comprobar la CPU", falta));
    }
    let usa_gib = cpu::tiene_paginas_de_1_gib();
    hecho!("PAT y NX disponibles, páginas de 1 GiB: {}", si_no(usa_gib));

    // Una imagen de hibernación válida se restaura aquí y no se vuelve; sin
    // imagen (o si no se puede restaurar) se sigue con el arranque normal.
    let firmware = hibernacion::intentar(firmware, sistema, tsc_inicio)?;

    paso!("Reuniendo entropía");
    let mut azar = Azar::reunir(&firmware);
    hecho!(
        "RDSEED {}, RDRAND {}, EFI_RNG {}, variación del TSC",
        si_no(azar.fuentes.rdseed),
        si_no(azar.fuentes.rdrand),
        si_no(azar.fuentes.rng_uefi)
    );

    let paquete = leer_paquete(&firmware)?;

    // Núcleo.
    paso!("Validando el ELF del núcleo");
    let elf = Elf::leer(paquete.nucleo.bytes()).map_err(|e| Fallo::nuevo("Validar el ELF del núcleo", Causa::Elf(e)))?;
    if !elf.es_independiente() {
        return Err(Fallo::mensaje("Validar el ELF del núcleo", "el núcleo no es independiente de su posición (ET_DYN)"));
    }
    if elf.secciones().next().is_none() {
        return Err(Fallo::mensaje("Validar el ELF del núcleo", "el ELF del núcleo no tiene cabeceras de sección"));
    }
    hecho!(
        "imagen de {} KiB, entrada {:#x}, {} reubicaciones",
        elf.tamano_imagen() / 1024,
        elf.punto_de_entrada(),
        cargar::contar_reubicaciones(&elf)
    );

    medir_en_tpm(&firmware, &paquete);

    paso!("Cargando el núcleo en una posición aleatoria");
    let nucleo = cargar::cargar(&firmware, &elf, &mut azar)?;
    hecho!(
        "física {:#x}, virtual {:#x}, entrada {:#x}",
        nucleo.fisica,
        nucleo.base_virtual,
        nucleo.entrada
    );

    // Registro persistente.
    paso!("Registro persistente");
    let mut registro = 0u64;
    let mut registro_paginas = 0usize;
    'reserva: for paginas in [REGISTRO_PAGINAS, REGISTRO_PAGINAS_MINIMO] {
        for direccion in DIRECCIONES_REGISTRO {
            if memoria::reservar_propia(&firmware, RESERVA_EXACTA, TipoRegion::RegistroPersistente, paginas, direccion)
                .is_ok()
            {
                registro = direccion;
                registro_paginas = paginas;
                break 'reserva;
            }
        }
    }
    if registro != 0 {
        hecho!(
            "{} KiB en {:#x}{}",
            registro_paginas as u64 * PAGINA / 1024,
            registro,
            if registro_paginas < REGISTRO_PAGINAS { " (sin lugar para el volcado de fallos)" } else { " (registro y volcado de fallos)" }
        );
    } else {
        aviso!("no se pudo reservar en ninguna de las direcciones; no habrá registro entre arranques");
    }

    // Trampolín bajo 1 MiB. Va como `DatosArranque` para que quede en el mapa
    // directo, por donde el núcleo lo escribe; el núcleo retiene su marco para
    // siempre (E-007).
    paso!("Página para el trampolín bajo 1 MiB");
    let trampolin = memoria::reservar_propia(&firmware, RESERVA_HASTA, TipoRegion::DatosArranque, 1, 0xF_FFFF)
        .map_err(|e| Fallo::nuevo("Reservar el trampolín", Causa::UefiEn("página bajo 1 MiB", e)))?;
    hecho!("{:#x}", trampolin);

    // Pila e InfoArranque.
    paso!("Pila inicial e información de arranque");
    let pila = memoria::reservar_propia_en_cero(&firmware, TipoRegion::DatosArranque, (PILA_BYTES / PAGINA) as usize)
        .map_err(|e| Fallo::nuevo("Reservar la pila", Causa::UefiEn("pila inicial", e)))?;
    let paginas_info = size_of::<InfoArranque>().div_ceil(PAGINA as usize);
    let info_fisica = memoria::reservar_propia_en_cero(&firmware, TipoRegion::DatosArranque, paginas_info)
        .map_err(|e| Fallo::nuevo("Reservar InfoArranque", Causa::UefiEn("estructura de información", e)))?;
    hecho!("pila {:#x}, información {:#x} ({} páginas)", pila, info_fisica, paginas_info);

    // Tablas de páginas: se reserva el bloque ahora y se arman ya sin firmware.
    let pantalla_datos = pantalla::datos_pantalla()
        .ok_or(Fallo::mensaje("Pantalla", "se perdieron los datos de la pantalla"))?;
    let buffer_mapa = memoria::reservar_buffer(&firmware, 0, "Reservar el búfer del mapa de memoria")?;
    let mapa_previo = memoria::leer_mapa(&firmware, &buffer_mapa)
        .map_err(|(e, _)| Fallo::nuevo("Leer el mapa de memoria", Causa::UefiEn("GetMemoryMap", e)))?;
    let tramos = memoria::contar_tramos_directos(&mapa_previo);
    let fin_previo = memoria::fin_de_memoria_directa(&mapa_previo);
    let desplazamiento_pantalla = pantalla_datos.fisica & (PAGINA - 1);
    let paginas_pantalla = (desplazamiento_pantalla + pantalla_datos.tamano).div_ceil(PAGINA);
    let paginas_tablas = paginas::paginas_necesarias(
        tramos,
        fin_previo.div_ceil(GIB).max(1),
        usa_gib,
        nucleo.paginas,
        paginas_pantalla,
    ) + ejecucion::paginas_de_tablas(&mapa_previo);
    paso!("Tablas de páginas");
    let tablas_fisica = memoria::reservar_propia_en_cero(&firmware, TipoRegion::DatosArranque, paginas_tablas)
        .map_err(|e| Fallo::nuevo("Reservar las tablas de páginas", Causa::UefiEn("tablas", e)))?;
    hecho!("{} páginas reservadas en {:#x}", paginas_tablas, tablas_fisica);

    // Salida del firmware.
    imprimirln!("Saliendo de los servicios de arranque de UEFI...");
    let tablas_firmware = buscar_tablas(&firmware);
    let mut mapa = memoria::salir_de_servicios(firmware, buffer_mapa)?;
    imprimir!("  - apagando interrupciones ... ");
    cpu::sin_interrupciones();
    pantalla::firmware_terminado();
    imprimirln!("hecho");
    imprimirln!("\x1b[92mServicios de arranque terminados.\x1b[0m {} descriptores en el mapa final.", mapa.cantidad());

    // A partir de aquí solo se llama a `SetVirtualAddressMap` (servicios de ejecución).
    // SEGURIDAD: `info_fisica` son `paginas_info` páginas propias, en cero, mapeadas en
    // identidad por el firmware (que sigue siendo el que tiene CR3); todo cero es un
    // valor válido de `InfoArranque` (enteros, arreglos y enums con discriminante 0).
    let info = unsafe { &mut *(info_fisica as *mut InfoArranque) };

    paso!("Mapa de memoria final");
    let mut regiones = Regiones::nuevas(&mut info.regiones);
    regiones.traducir(&mapa)?;
    let pantalla_inicio = pantalla_datos.fisica & !(PAGINA - 1);
    let pantalla_fin = (pantalla_datos.fisica + pantalla_datos.tamano + PAGINA - 1) & !(PAGINA - 1);
    regiones.superponer(RegionMemoria {
        inicio: pantalla_inicio,
        paginas: (pantalla_fin - pantalla_inicio) / PAGINA,
        tipo: TipoRegion::Pantalla,
        atributos_efi: 2, // EFI_MEMORY_WC
        virtual_efi: 0,
    })?;
    let cantidad_regiones = regiones.cantidad();
    hecho!("{} regiones", cantidad_regiones);

    // Posición del mapa directo: toda la memoria debe caber antes de la zona del núcleo.
    let fin_directo = regiones
        .como_rebanada()
        .iter()
        .filter(|r| memoria::es_memoria_directa(r.tipo))
        .map(|r| r.fin())
        .max()
        .unwrap_or(0);
    let gib_directos = fin_directo.div_ceil(GIB).max(1);
    let espacio_directo = (ZONA_NUCLEO_INICIO - MAPA_DIRECTO_MIN) / GIB;
    if gib_directos > espacio_directo {
        return Err(Fallo::nuevo(
            "Mapa directo",
            Causa::MensajeNumero("la memoria física no cabe en el mapa directo; GiB necesarios", gib_directos),
        ));
    }
    let posiciones = MAPA_DIRECTO_POSICIONES.min(espacio_directo - gib_directos + 1);
    let base_directa = MAPA_DIRECTO_MIN + azar.por_debajo_de(posiciones) * GIB;

    paso!("Armando las tablas de páginas");
    // SEGURIDAD: el bloque es propio, está en cero y solo lo toca este constructor.
    let mut tablas = unsafe { Constructor::nuevo(tablas_fisica, paginas_tablas) }
        .map_err(|e| e.a_fallo("Tablas de páginas"))?;
    tablas
        .mapear_directo(base_directa, regiones.como_rebanada(), usa_gib)
        .map_err(|e| e.a_fallo("Mapa directo"))?;
    for segmento in elf.programas().filter(|p| p.tipo == PT_LOAD) {
        tablas
            .mapear_segmento(&segmento, nucleo.vaddr_minima, nucleo.base_virtual, nucleo.fisica)
            .map_err(|e| e.a_fallo("Imagen del núcleo"))?;
    }
    tablas
        .mapear_pantalla(PANTALLA_TEMPRANA, pantalla_inicio, paginas_pantalla)
        .map_err(|e| e.a_fallo("Pantalla"))?;
    let pagina_del_salto = cpu::direccion_del_salto() & !(PAGINA - 1);
    tablas
        .mapear_identidad_del_salto(pagina_del_salto, PAGINAS_DEL_SALTO)
        .map_err(|e| e.a_fallo("Identidad del salto"))?;
    hecho!("mapa directo en {:#x} ({} GiB), identidad del salto en {:#x}", base_directa, gib_directos, pagina_del_salto);

    // Servicios de ejecución: lo último que se mapea, para que si se acaban
    // las tablas no falte nada de lo anterior. Sin ellos el núcleo sigue.
    paso!("Servicios de ejecución de UEFI");
    // SEGURIDAD: ya se salió de los servicios de arranque, las interrupciones
    // están apagadas y CR3 sigue siendo el del firmware; `sistema` es la tabla
    // que recibió `efi_main`, la tabla de atributos salió de su tabla de
    // configuración y `mapa` es el del último `GetMemoryMap`, ya traducido.
    let tabla_sistema_efi =
        match unsafe { ejecucion::preparar(sistema, tablas_firmware.atributos_memoria, &mut mapa, &mut tablas) } {
            Ok(listos) => {
                regiones.asignar_virtual_efi(|fisica| listos.virtual_de(fisica));
                hecho!(
                    "{} regiones, {} páginas en {:#x}; tabla de atributos de memoria: {}; tabla del sistema en {:#x}",
                    listos.regiones,
                    listos.paginas,
                    listos.virtual_de(listos.base_fisica),
                    si_no(listos.con_tabla_atributos),
                    listos.sistema_virtual
                );
                listos.sistema_virtual
            }
            Err(fallo) => {
                aviso!("{}; el núcleo sigue sin servicios de ejecución", fallo.causa);
                0
            }
        };

    // InfoArranque.
    info.firma = FIRMA_INFO;
    info.version = VERSION_INFO;
    info.mapa_directo = base_directa;
    info.nucleo_virtual = nucleo.base_virtual;
    info.nucleo_fisica = nucleo.fisica;
    info.nucleo_tamano = nucleo.tamano;
    info.nucleo_elf_fisica = paquete.nucleo.fisica;
    info.nucleo_elf_tamano = paquete.nucleo.tamano;
    info.pila_inicial = base_directa + pila;
    info.pila_inicial_tamano = PILA_BYTES;
    info.tablas_paginas = tablas.raiz();
    info.trampolin_fisica = trampolin;
    info.pantalla = pantalla_datos;
    info.pantalla_virtual = PANTALLA_TEMPRANA + desplazamiento_pantalla;
    info.rsdp = tablas_firmware.rsdp;
    info.smbios = tablas_firmware.smbios;
    info.tabla_sistema_efi = tabla_sistema_efi;
    info.tsc_inicio_cargador = tsc_inicio;
    info.semilla = azar.semilla();
    info.registro_previo = registro;
    info.registro_previo_tamano = if registro != 0 { (registro_paginas as u64) * PAGINA } else { 0 };
    info.opciones = paquete.opciones;
    info.particion = paquete.particion;
    info.cantidad_regiones = cantidad_regiones as u32;
    info.cantidad_programas = paquete.cantidad as u32;
    info.programas = paquete.programas;

    // La pila arranca como si la hubieran llamado: dirección de retorno 0 y RSP ≡ 8 (mod 16).
    let cima = pila + PILA_BYTES - 8;
    // SEGURIDAD: `cima` está dentro de la pila propia (última palabra), alineada a 8.
    unsafe { (cima as *mut u64).write(0) };
    let pila_virtual = base_directa + cima;
    let info_virtual = base_directa + info_fisica;

    imprimirln!(
        "Saltando al núcleo: entrada {:#x}, información {:#x}, pila {:#x}, tablas {:#x}",
        nucleo.entrada,
        info_virtual,
        pila_virtual,
        tablas.raiz()
    );

    info.consola = pantalla::estado_consola();
    info.tsc_salto_nucleo = cpu::leer_tsc();

    // SEGURIDAD de lo que sigue: EFER.NXE y CR0.WP se encienden antes de cargar las
    // tablas (que usan NX y confían en WP); el PAT se reprograma con cachés
    // vaciados antes y después, y CR3 se recarga en el salto, que vacía el TLB.
    // La rutina de salto está mapeada en identidad en las tablas nuevas.
    cpu::sin_interrupciones();
    unsafe {
        let efer = cpu::leer_msr(cpu::MSR_EFER);
        cpu::escribir_msr(cpu::MSR_EFER, efer | cpu::EFER_NXE);
        cpu::escribir_cr0(cpu::leer_cr0() | cpu::CR0_WP);
        cpu::soltar_paginas_globales();
        cpu::vaciar_caches();
        cpu::escribir_msr(cpu::MSR_PAT, pat::VALOR_MSR);
        cpu::vaciar_caches();
        cpu::saltar_al_nucleo(tablas.raiz(), pila_virtual, nucleo.entrada, info_virtual)
    }
}

/// Lee el núcleo, los programas y las opciones del volumen de arranque.
fn leer_paquete(firmware: &Firmware) -> Result<Paquete, Fallo> {
    paso!("Abriendo el volumen de arranque");
    let raiz = Archivo::raiz(firmware)
        .map_err(|e| Fallo::nuevo("Abrir el volumen de arranque", Causa::UefiEn("raíz del volumen", e)))?;
    hecho!();

    // Una actualización que se cortó entre sus dos cambios de nombre deja solo
    // la versión anterior, entera, en \NUVAROK.ANT.
    paso!("Abriendo \\NUVAROK");
    let raiz = match raiz.abrir(utf16!("\\NUVAROK")) {
        Ok(carpeta) => {
            hecho!();
            carpeta
        }
        Err(NO_ENCONTRADO) => {
            let anterior = raiz
                .abrir(utf16!("\\NUVAROK.ANT"))
                .map_err(|e| Fallo::nuevo("Abrir \\NUVAROK", Causa::UefiEn("ni \\NUVAROK ni \\NUVAROK.ANT", e)))?;
            aviso!("no está; se arranca la versión anterior, de \\NUVAROK.ANT");
            anterior
        }
        Err(e) => return Err(Fallo::nuevo("Abrir \\NUVAROK", Causa::UefiEn("abrir el directorio", e))),
    };

    paso!("Leyendo NUCLEO.ELF");
    let nucleo = archivos::leer_ruta(firmware, &raiz, utf16!("NUCLEO.ELF"), "Leer NUCLEO.ELF")?;
    hecho!("{} bytes", nucleo.tamano);

    paso!("Leyendo OPCIONES.TXT");
    let mut opciones = [0u8; LARGO_OPCIONES];
    match archivos::leer_ruta_opcional(firmware, &raiz, utf16!("OPCIONES.TXT"), "Leer OPCIONES.TXT")? {
        None => hecho!("no existe; sin opciones"),
        Some(leido) => {
            let largo = copiar_opciones(leido.bytes(), &mut opciones)?;
            // El archivo ya no hace falta: se devuelven sus páginas.
            let paginas = (leido.tamano as usize).div_ceil(PAGINA as usize).max(1);
            let _ = memoria::liberar_propia(firmware, leido.fisica, paginas);
            hecho!("{} bytes de opciones", largo);
        }
    }

    // La medición quedó encendida: este arranque se mide desde el principio.
    let g = comun::medicion::VARIABLE_GUID;
    if firmware.hay_variable(utf16!(comun::medicion::VARIABLE), &uefi::Guid::nuevo(g.datos1, g.datos2, g.datos3, g.datos4)) {
        paso!("Dejando encendida la medición");
        if agregar_opcion(&mut opciones, comun::medicion::OPCION_SEGUIR) {
            hecho!();
        } else {
            aviso!("la línea de opciones no tiene lugar; se medirá cuando entre Nuvarok");
        }
    }

    let mut programas = [Programa::VACIO; MAX_PROGRAMAS];
    let mut cantidad = 0;
    leer_carpeta(firmware, &raiz, "PROGRAMAS", utf16!("PROGRAMAS"), &mut programas, &mut cantidad)?;
    if cantidad == 0 || !programas[0].nombre.starts_with(b"inicio.elf\0") {
        return Err(Fallo::mensaje("Listar PROGRAMAS", "falta INICIO.ELF, el primer programa"));
    }
    // Lo que solo usan las pruebas no se lee si no se pidieron.
    if comun::opciones::bandera(texto_opciones(&opciones), "pruebas") {
        // Una instalación en disco no las lleva.
        if matches!(raiz.abrir(utf16!("PRUEBAS")), Err(NO_ENCONTRADO)) {
            paso!("Abriendo PRUEBAS");
            aviso!("no está: se piden pruebas y este disco no trae sus archivos");
        } else {
            leer_carpeta(firmware, &raiz, "PRUEBAS", utf16!("PRUEBAS"), &mut programas, &mut cantidad)?;
        }
    }

    paso!("Reconociendo la partición de arranque");
    let particion = match archivos::particion_de_arranque(firmware) {
        Some(guid) => {
            hecho!();
            guid
        }
        None => {
            hecho!("el firmware no la dice");
            [0; 16]
        }
    };
    Ok(Paquete { nucleo, programas, cantidad, opciones, particion })
}

/// Agrega al paquete los archivos de una carpeta de `\NUVAROK`; `raiz` es
/// `\NUVAROK`.
fn leer_carpeta(
    firmware: &Firmware,
    raiz: &Archivo,
    carpeta: &str,
    ruta: &[u16],
    programas: &mut [Programa; MAX_PROGRAMAS],
    cantidad: &mut usize,
) -> Result<(), Fallo> {
    paso!("Abriendo {}", carpeta);
    let directorio =
        raiz.abrir(ruta).map_err(|e| Fallo::nuevo("Abrir una carpeta de programas", Causa::UefiEn("abrir el directorio", e)))?;
    let mut entradas = [Entrada::VACIA; MAX_PROGRAMAS];
    let hay = archivos::listar(&directorio, &mut entradas, *cantidad, "Listar una carpeta de programas")?;
    hecho!("{} archivos", hay);
    for entrada in entradas.iter().take(hay) {
        paso!("Leyendo {}", core::str::from_utf8(entrada.nombre()).unwrap_or("?"));
        let archivo = directorio
            .abrir(&entrada.original[..=entrada.largo])
            .map_err(|e| Fallo::nuevo("Abrir un programa", Causa::UefiEn("abrir el archivo", e)))?;
        let leido = archivos::leer_completo(firmware, &archivo, "Leer un programa")?;
        // `listar` no deja pasar del máximo entre todas las carpetas.
        let programa = &mut programas[*cantidad];
        programa.nombre[..entrada.largo].copy_from_slice(entrada.nombre());
        debug_assert!(entrada.largo < LARGO_NOMBRE);
        programa.fisica = leido.fisica;
        programa.tamano = leido.tamano;
        *cantidad += 1;
        hecho!("{} bytes", leido.tamano);
    }
    Ok(())
}

/// La línea de opciones ya copiada (`copiar_opciones` la validó).
fn texto_opciones(opciones: &[u8; LARGO_OPCIONES]) -> &str {
    let largo = opciones.iter().position(|&b| b == 0).unwrap_or(LARGO_OPCIONES);
    core::str::from_utf8(&opciones[..largo]).unwrap_or("")
}

/// Agrega una bandera a la línea de opciones; `false` si no cabe.
fn agregar_opcion(opciones: &mut [u8; LARGO_OPCIONES], bandera: &str) -> bool {
    let largo = opciones.iter().position(|&b| b == 0).unwrap_or(LARGO_OPCIONES);
    let desde = if largo == 0 { 0 } else { largo + 1 };
    // Queda al menos un 0 al final.
    if desde + bandera.len() >= LARGO_OPCIONES {
        return false;
    }
    if largo != 0 {
        opciones[largo] = b' ';
    }
    opciones[desde..desde + bandera.len()].copy_from_slice(bandera.as_bytes());
    true
}

/// Copia la primera línea del archivo de opciones, validada como UTF-8.
fn copiar_opciones(bytes: &[u8], destino: &mut [u8; LARGO_OPCIONES]) -> Result<usize, Fallo> {
    const PASO: &str = "Leer OPCIONES.TXT";
    let sin_marca = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let fin = sin_marca.iter().position(|&b| b == b'\n' || b == b'\r').unwrap_or(sin_marca.len());
    let mut linea = &sin_marca[..fin];
    while let Some((&ultimo, resto)) = linea.split_last() {
        if ultimo == b' ' || ultimo == b'\t' {
            linea = resto;
        } else {
            break;
        }
    }
    if linea.len() >= LARGO_OPCIONES {
        return Err(Fallo::nuevo(
            PASO,
            Causa::MensajeNumero("la línea de opciones no cabe; bytes máximos", LARGO_OPCIONES as u64 - 1),
        ));
    }
    if core::str::from_utf8(linea).is_err() {
        return Err(Fallo::mensaje(PASO, "la línea de opciones no es UTF-8 válido"));
    }
    destino[..linea.len()].copy_from_slice(linea);
    Ok(linea.len())
}

/// Mide el núcleo y cada programa en el PCR 9 del TPM, si hay TPM 2.0.
fn medir_en_tpm(firmware: &Firmware, paquete: &Paquete) {
    paso!("Midiendo en el TPM 2.0 (PCR 9)");
    let Some(tpm) = tpm::Tpm::buscar(firmware) else {
        aviso!("no hay protocolo EFI_TCG2_PROTOCOL; se sigue sin medir");
        return;
    };
    let mut medidos = 0usize;
    let mut resultado = tpm.medir(paquete.nucleo.fisica, paquete.nucleo.tamano, "nuvarok:nucleo.elf");
    if resultado.is_ok() {
        medidos += 1;
        for programa in paquete.programas.iter().take(paquete.cantidad) {
            resultado = tpm.medir(programa.fisica, programa.tamano, programa.nombre());
            if resultado.is_err() {
                break;
            }
            medidos += 1;
        }
    }
    match resultado {
        Ok(()) => hecho!("{} archivos", medidos),
        Err(e) => aviso!("el TPM rechazó una medición ({}); se siguió sin medir lo demás", nombre_estado(e)),
    }
}

/// Direcciones físicas de tablas del firmware (0 si no está).
struct TablasFirmware {
    rsdp: u64,
    smbios: u64,
    /// EFI_MEMORY_ATTRIBUTES_TABLE: permisos finos de los servicios de ejecución.
    atributos_memoria: u64,
}

/// Busca el RSDP de ACPI (2.0 y, si no, 1.0), la tabla SMBIOS 3 y la tabla de
/// atributos de memoria en la tabla de configuración.
fn buscar_tablas(firmware: &Firmware) -> TablasFirmware {
    // SEGURIDAD: la tabla del sistema y su tabla de configuración las mantiene el
    // firmware y valen mientras duran los servicios de arranque; se lee solo
    // `cantidad_configuracion` entradas.
    let (cantidad, entradas) = unsafe {
        let tabla = &*firmware.tabla_sistema();
        (tabla.cantidad_configuracion, tabla.configuracion)
    };
    let mut acpi_2 = 0u64;
    let mut acpi_1 = 0u64;
    let mut smbios = 0u64;
    let mut atributos_memoria = 0u64;
    if !entradas.is_null() {
        for i in 0..cantidad {
            // SEGURIDAD: `i < cantidad` y la tabla tiene `cantidad` entradas.
            let entrada = unsafe { &*entradas.add(i) };
            let direccion = entrada.tabla as u64;
            if entrada.guid == GUID_ACPI_2 {
                acpi_2 = direccion;
            } else if entrada.guid == GUID_ACPI_1 {
                acpi_1 = direccion;
            } else if entrada.guid == GUID_SMBIOS_3 {
                smbios = direccion;
            } else if entrada.guid == GUID_ATRIBUTOS_MEMORIA {
                atributos_memoria = direccion;
            }
        }
    }
    paso!("Tablas ACPI, SMBIOS y atributos de memoria");
    let rsdp = if acpi_2 != 0 { acpi_2 } else { acpi_1 };
    hecho!(
        "RSDP {} ({:#x}), SMBIOS 3 {} ({:#x}), atributos de memoria {} ({:#x})",
        if acpi_2 != 0 { "2.0" } else if acpi_1 != 0 { "1.0" } else { "no encontrado" },
        rsdp,
        si_no(smbios != 0),
        smbios,
        si_no(atributos_memoria != 0),
        atributos_memoria
    );
    TablasFirmware { rsdp, smbios, atributos_memoria }
}
