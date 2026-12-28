//! Los espacios de los programas y sus órdenes para las colas. Cada espacio es un contexto de traducción de la gráfica (del 1 al 15), con su
//! directorio y sus tablas de páginas en memoria de video: lo que un programa
//! manda solo alcanza lo que se le mapeó.
//!
//! Las órdenes se copian a una zona que el programa no puede escribir y antes se
//! revisa que no toquen nada de los demás: las de copias aquí y las de la cola
//! gráfica en `gfx`.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::vec::Vec;

use controlador::familias::video::cuadro::{Cuadro, Zona};
use controlador::familias::video::{EstadoTrabajo, FIN_CLIENTE, INICIO_CLIENTE};
use controlador::pci::dma;
use controlador::{Causa, Fallo};

use crate::chip::{Chip, Familia};
use crate::dibujo::cuadro::{self, Uso};
use crate::pm4::{self, Tipo};
use crate::memoria::{
    Almacen, Bloque, Gmc, PTE_COHERENTE, PTE_EJECUTABLE, PTE_ESCRIBIR, PTE_LEER, PTE_SISTEMA, PTE_VALIDA, VM_CONTEXTOS,
    VM_PAGINAS, VM_POR_TABLA,
};
use crate::motores::{Cola, Motores};

const PAGINA: u64 = 4096;
/// Dónde queda la página de los sombreadores incluidos dentro del espacio.
const INCLUIDOS_EN: u64 = 0x40_0000;
/// Dónde quedan las órdenes dentro del espacio: debajo de lo del programa.
const ORDENES_EN: u64 = 0x80_0000;
const ORDENES_BYTES: u64 = 256 << 10;
/// Lo que puede ocupar un trabajo, en palabras.
const ORDENES_PALABRAS: u64 = ORDENES_BYTES / 4;
const DIRECTORIO_BYTES: u64 = VM_PAGINAS / VM_POR_TABLA * 8;
const TABLA_BYTES: u64 = VM_POR_TABLA * 8;
/// Cuántos trabajos terminados se recuerdan.
const RECORDADOS: usize = 1024;
/// `CHUB_CONTROL` de Kaveri: que no se salte la traducción.
const CHUB_CONTROL: u32 = 0x0619;

fn argumento(texto: impl Into<alloc::string::String>) -> Fallo {
    Fallo::nuevo(Causa::Argumento, texto)
}

/// De dónde salen las páginas de un mapa.
enum Fuente {
    /// Seguidas en la memoria de video, desde esta dirección física.
    Video(u64),
    /// Las direcciones de bus de cada página de memoria del sistema.
    Sistema(Vec<u64>),
}

struct Mapa {
    bufer: u32,
    paginas: u64,
    banderas: u64,
    fuente: Fuente,
}

impl Mapa {
    fn entrada(&self, n: u64) -> u64 {
        let direccion = match &self.fuente {
            Fuente::Video(desde) => desde + n * PAGINA,
            Fuente::Sistema(bus) => bus.get(n as usize).copied().unwrap_or(0),
        };
        direccion & !(PAGINA - 1) | self.banderas
    }
}

struct Espacio {
    vmid: u32,
    directorio: Bloque,
    /// Las tablas de páginas que hay, por su entrada del directorio.
    tablas: BTreeMap<u64, Bloque>,
    /// Los mapas, por su dirección.
    mapas: BTreeMap<u64, Mapa>,
    ordenes: Bloque,
    /// Palabras ya usadas de la zona de órdenes.
    usado: u64,
    /// La tanda del último trabajo en cada cola.
    ultima: [Option<u32>; Cola::CUANTAS],
    /// Un fallo de traducción todavía sin atribuir a un trabajo.
    fallo: Option<Fallo>,
}

struct Trabajo {
    cliente: u32,
    cola: Cola,
    tanda: u32,
    /// `None`: en curso. `Some(None)`: hecho. `Some(Some(_))`: falló.
    fin: Option<Option<Fallo>>,
}

pub struct Clientes {
    chip: Chip,
    espacios: BTreeMap<u32, Espacio>,
    trabajos: BTreeMap<u64, Trabajo>,
    ultimo_cliente: u32,
    ultimo_trabajo: u64,
    /// La dirección de bus de la página de los sombreadores incluidos; sin ella
    /// no se dibuja.
    incluidos: Option<u64>,
}

/// Revisa las órdenes de copia de un programa: solo nada, copia, relleno y escritura en
/// memoria, cada paquete entero. Ninguna toca registros ni lanza otras órdenes.
fn revisar_copias(sdma: bool, palabras: &[u32]) -> Result<(), Fallo> {
    let mut i = 0usize;
    while let Some(&cabecera) = palabras.get(i) {
        let largo = if sdma {
            match cabecera {
                0 => Some(1),
                // Copia lineal.
                1 => Some(7),
                // Escritura lineal: la cuenta va en la cuarta palabra.
                2 => palabras.get(i + 3).and_then(|&n| usize::try_from(n).ok()).and_then(|n| n.checked_add(4)),
                // Relleno.
                11 => Some(5),
                _ => None,
            }
        } else {
            let cuenta = (cabecera & 0xf_ffff) as usize;
            match cabecera >> 28 {
                0xf if cabecera == 0xf000_0000 => Some(1),
                // Copia lineal (el bit 26 la hace por bytes).
                0x3 if cabecera & !(1 << 26 | 0xf_ffff) == 3 << 28 => Some(5),
                0xd if cabecera & !0xf_ffff == 0xd << 28 => Some(4),
                0x2 if cabecera & !0xf_ffff == 2 << 28 => Some(3 + cuenta),
                _ => None,
            }
        };
        let fin = largo.and_then(|l| i.checked_add(l)).filter(|&f| f <= palabras.len());
        let Some(fin) = fin else {
            return Err(argumento(format!("la orden {cabecera:#010x} de la palabra {i} no se admite o está cortada")));
        };
        i = fin;
    }
    Ok(())
}

impl Clientes {
    pub fn nuevos(chip: Chip, incluidos: Option<u64>) -> Clientes {
        let (espacios, trabajos) = (BTreeMap::new(), BTreeMap::new());
        Clientes { chip, espacios, trabajos, ultimo_cliente: 0, ultimo_trabajo: 0, incluidos }
    }

    fn espacio(&self, cliente: u32) -> Result<&Espacio, Fallo> {
        self.espacios.get(&cliente).ok_or_else(|| argumento(format!("no existe el cliente {cliente}")))
    }

    fn escribir_entrada(gmc: &Gmc, tabla: &Bloque, indice: u64, valor: u64) {
        if let Almacen::Video { desde } = tabla.almacen {
            gmc.poner64(desde + indice * 8, valor);
        }
    }

    /// Escribe (o borra) las entradas de `paginas` páginas desde `direccion`,
    /// creando las tablas que falten.
    fn entradas(
        gmc: &mut Gmc,
        directorio: &Bloque,
        tablas: &mut BTreeMap<u64, Bloque>,
        direccion: u64,
        paginas: u64,
        valor: impl Fn(u64) -> u64,
    ) -> Result<(), Fallo> {
        for n in 0..paginas {
            let pagina = direccion / PAGINA + n;
            let (en_directorio, en_tabla) = (pagina / VM_POR_TABLA, pagina % VM_POR_TABLA);
            if !tablas.contains_key(&en_directorio) {
                let tabla = gmc.reservar_video(TABLA_BYTES, PAGINA)?;
                Clientes::escribir_entrada(gmc, directorio, en_directorio, tabla.direccion | PTE_VALIDA);
                tablas.insert(en_directorio, tabla);
            }
            if let Some(tabla) = tablas.get(&en_directorio) {
                Clientes::escribir_entrada(gmc, tabla, en_tabla, valor(n));
            }
        }
        Ok(())
    }

    /// Mapea en el espacio la zona de órdenes y la página de los incluidos.
    fn poner_ordenes(gmc: &mut Gmc, e: &mut Espacio, incluidos: Option<u64>) -> Result<(), Fallo> {
        if let Some(bus) = incluidos {
            // La leen y la ejecutan; nadie la escribe.
            let entrada = bus & !(PAGINA - 1) | PTE_VALIDA | PTE_SISTEMA | PTE_COHERENTE | PTE_LEER | PTE_EJECUTABLE;
            Clientes::entradas(gmc, &e.directorio, &mut e.tablas, INCLUIDOS_EN, 1, |_| entrada)?;
        }
        let Some(tramos) = e.ordenes.tramos() else {
            return Err(Fallo::protocolo("las órdenes no están en memoria del sistema"));
        };
        let bus: Vec<u64> = (0..ORDENES_BYTES / PAGINA).filter_map(|n| tramos.bus_en((n * PAGINA) as usize)).collect();
        // Sin permiso de escritura: el programa no cambia lo ya revisado.
        let banderas = PTE_VALIDA | PTE_SISTEMA | PTE_COHERENTE | PTE_LEER | PTE_EJECUTABLE;
        let mapa = Mapa { bufer: 0, paginas: bus.len() as u64, banderas, fuente: Fuente::Sistema(bus) };
        Clientes::entradas(gmc, &e.directorio, &mut e.tablas, ORDENES_EN, mapa.paginas, |n| mapa.entrada(n))
    }

    fn soltar(gmc: &mut Gmc, e: Espacio) -> Result<(), Fallo> {
        gmc.directorio_de(e.vmid, gmc.sin_directorio());
        gmc.actualizar_tablas()?;
        for (_, tabla) in e.tablas {
            gmc.soltar(tabla)?;
        }
        gmc.soltar(e.directorio)?;
        gmc.soltar(e.ordenes)
    }

    pub fn abrir(&mut self, gmc: &mut Gmc) -> Result<u32, Fallo> {
        let vmid = (1..VM_CONTEXTOS)
            .find(|v| self.espacios.values().all(|e| e.vmid != *v))
            .ok_or_else(|| Fallo::nuevo(Causa::Lleno, format!("los {} espacios de la gráfica están en uso", VM_CONTEXTOS - 1)))?;
        let cliente = self.ultimo_cliente.checked_add(1).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "se acabaron los números"))?;
        let directorio = gmc.reservar_video(DIRECTORIO_BYTES, PAGINA)?;
        let ordenes = match gmc.reservar_sistema(ORDENES_BYTES) {
            Ok(b) => b,
            Err(f) => {
                gmc.soltar(directorio)?;
                return Err(f);
            }
        };
        let mut e = Espacio {
            vmid,
            directorio,
            tablas: BTreeMap::new(),
            mapas: BTreeMap::new(),
            ordenes,
            usado: 0,
            ultima: [None; Cola::CUANTAS],
            fallo: None,
        };
        if let Err(f) = Clientes::poner_ordenes(gmc, &mut e, self.incluidos) {
            Clientes::soltar(gmc, e)?;
            return Err(f);
        }
        gmc.directorio_de(vmid, e.directorio.direccion);
        gmc.actualizar_tablas()?;
        self.espacios.insert(cliente, e);
        self.ultimo_cliente = cliente;
        Ok(cliente)
    }

    /// La tanda que hay que esperar en cada cola antes de tocar el espacio.
    pub fn pendiente(&self, cliente: u32) -> [Option<u32>; Cola::CUANTAS] {
        self.espacios.get(&cliente).map_or([None; Cola::CUANTAS], |e| e.ultima)
    }

    /// Cierra el espacio y da los búferes que tenía mapeados.
    pub fn cerrar(&mut self, gmc: &mut Gmc, cliente: u32) -> Result<Vec<u32>, Fallo> {
        let e = self.espacios.remove(&cliente).ok_or_else(|| argumento(format!("no existe el cliente {cliente}")))?;
        for t in self.trabajos.values_mut() {
            if t.cliente == cliente && t.fin.is_none() {
                t.fin = Some(Some(Fallo::nuevo(Causa::Argumento, "su espacio se cerró")));
            }
        }
        let bufers = e.mapas.values().map(|m| m.bufer).collect();
        Clientes::soltar(gmc, e)?;
        Ok(bufers)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn mapear(
        &mut self,
        gmc: &mut Gmc,
        cliente: u32,
        bufer: u32,
        bloque: &Bloque,
        direccion: u64,
        escribir: bool,
        ejecutar: bool,
    ) -> Result<(), Fallo> {
        let fin_del_espacio = FIN_CLIENTE.min(VM_PAGINAS * PAGINA);
        let fin = direccion.checked_add(bloque.largo);
        if direccion % PAGINA != 0 || direccion < INICIO_CLIENTE || fin.is_none_or(|f| f > fin_del_espacio) {
            return Err(argumento(format!(
                "{direccion:#x}: un mapa va alineado a 4 KiB y entre {INICIO_CLIENTE:#x} y {fin_del_espacio:#x}"
            )));
        }
        let fin = direccion + bloque.largo;
        let fisica = gmc.fisica_video(self.chip.integrada());
        let e = self.espacios.get_mut(&cliente).ok_or_else(|| argumento(format!("no existe el cliente {cliente}")))?;
        let antes = e.mapas.range(..fin).next_back();
        if antes.is_some_and(|(&d, m)| d + m.paginas * PAGINA > direccion) {
            return Err(argumento(format!("{direccion:#x}: ya hay un búfer mapeado ahí")));
        }
        let paginas = bloque.largo / PAGINA;
        let mut banderas = PTE_VALIDA | PTE_LEER;
        if escribir {
            banderas |= PTE_ESCRIBIR;
        }
        if ejecutar {
            banderas |= PTE_EJECUTABLE;
        }
        let fuente = match &bloque.almacen {
            Almacen::Video { desde } => Fuente::Video(fisica + desde),
            Almacen::Sistema { tramos, .. } => {
                banderas |= PTE_SISTEMA | PTE_COHERENTE;
                let bus: Vec<u64> = (0..paginas).filter_map(|n| tramos.bus_en((n * PAGINA) as usize)).collect();
                if bus.len() as u64 != paginas {
                    return Err(Fallo::protocolo("la memoria DMA no tiene todas sus páginas"));
                }
                Fuente::Sistema(bus)
            }
        };
        let mapa = Mapa { bufer, paginas, banderas, fuente };
        if let Err(f) = Clientes::entradas(gmc, &e.directorio, &mut e.tablas, direccion, paginas, |n| mapa.entrada(n)) {
            Clientes::entradas(gmc, &e.directorio, &mut e.tablas, direccion, paginas, |_| 0)?;
            return Err(f);
        }
        e.mapas.insert(direccion, mapa);
        gmc.actualizar_tablas()
    }

    /// Quita el mapa que empieza en `direccion` y da su búfer.
    pub fn desmapear(&mut self, gmc: &mut Gmc, cliente: u32, direccion: u64) -> Result<u32, Fallo> {
        let e = self.espacios.get_mut(&cliente).ok_or_else(|| argumento(format!("no existe el cliente {cliente}")))?;
        let mapa = e.mapas.remove(&direccion).ok_or_else(|| argumento(format!("no hay nada mapeado en {direccion:#x}")))?;
        Clientes::entradas(gmc, &e.directorio, &mut e.tablas, direccion, mapa.paginas, |_| 0)?;
        gmc.actualizar_tablas()?;
        Ok(mapa.bufer)
    }

    /// Revisa las órdenes, las copia a la zona del espacio y las lanza.
    pub fn ordenar(
        &mut self,
        gmc: &mut Gmc,
        motores: &mut Motores,
        cliente: u32,
        cola: Cola,
        palabras: &[u32],
    ) -> Result<u64, Fallo> {
        self.espacio(cliente)?;
        match cola {
            Cola::Copias => revisar_copias(self.chip.familia() != Familia::Si, palabras)?,
            Cola::Grafica => pm4::revisar(self.chip.familia(), Tipo::Grafica, palabras)?,
            Cola::Computo => pm4::revisar(self.chip.familia(), Tipo::Computo, palabras)?,
        }
        // La longitud de una tanda de órdenes es múltiplo de 8.
        let largo = (palabras.len().max(1) as u64).next_multiple_of(8);
        if largo > ORDENES_PALABRAS {
            return Err(argumento(format!("{} palabras: un trabajo lleva hasta {ORDENES_PALABRAS}", palabras.len())));
        }
        self.apartar(gmc, motores, cliente, largo)?;
        self.lanzar(gmc, motores, cliente, cola, palabras, largo)
    }

    /// Deja `palabras` seguidas libres en la zona de órdenes del cliente: si no
    /// quedan, espera a sus trabajos y empieza de nuevo.
    fn apartar(&mut self, gmc: &Gmc, motores: &Motores, cliente: u32, palabras: u64) -> Result<(), Fallo> {
        let e = self.espacios.get_mut(&cliente).ok_or_else(|| argumento(format!("no existe el cliente {cliente}")))?;
        if e.usado + palabras > ORDENES_PALABRAS {
            for c in Cola::TODAS {
                if let Some(tanda) = e.ultima[c.numero()] {
                    motores.esperar(gmc, c, tanda, c.plazo_us())?;
                }
            }
            e.usado = 0;
        }
        Ok(())
    }

    /// Copia `largo` palabras de órdenes (rellenas) a la zona ya apartada y las
    /// lanza.
    fn lanzar(
        &mut self,
        gmc: &mut Gmc,
        motores: &mut Motores,
        cliente: u32,
        cola: Cola,
        palabras: &[u32],
        largo: u64,
    ) -> Result<u64, Fallo> {
        let trabajo = self.ultimo_trabajo + 1;
        let e = self.espacios.get_mut(&cliente).ok_or_else(|| argumento(format!("no existe el cliente {cliente}")))?;
        let Some(t) = e.ordenes.tramos() else {
            return Err(Fallo::protocolo("las órdenes no están en memoria del sistema"));
        };
        let nada = motores.nada(cola);
        for n in 0..largo {
            let palabra = palabras.get(n as usize).copied().unwrap_or(nada);
            t.escribir::<u32>(((e.usado + n) * 4) as usize, palabra);
        }
        dma::publicar();
        gmc.vaciar_hdp();
        let tanda = motores.lanzar(gmc, cola, ORDENES_EN + e.usado * 4, largo as u32, e.vmid)?;
        e.usado += largo;
        e.ultima[cola.numero()] = Some(tanda);
        self.ultimo_trabajo = trabajo;
        self.trabajos.insert(trabajo, Trabajo { cliente, cola, tanda, fin: None });
        Ok(trabajo)
    }

    /// Cada memoria que usa un cuadro tiene que estar entera en un mapa del
    /// cliente con el permiso que pide.
    fn comprobar_usos(e: &Espacio, usos: &[Uso]) -> Result<(), Fallo> {
        for u in usos {
            let bien = e.mapas.range(..=u.zona.direccion).next_back().is_some_and(|(&desde, m)| {
                Zona::nueva(desde, m.paginas * PAGINA).contiene(&u.zona)
                    && (!u.escribe || m.banderas & PTE_ESCRIBIR != 0)
                    && (!u.ejecuta || m.banderas & PTE_EJECUTABLE != 0)
            });
            if !bien {
                return Err(argumento(format!(
                    "dibujo: {} ({:#x}, {} bytes) no está entero en un búfer mapeado con ese permiso",
                    u.que, u.zona.direccion, u.zona.largo
                )));
            }
        }
        Ok(())
    }

    /// Dibuja un cuadro en el espacio del cliente, con sus direcciones. Las
    /// órdenes las arma el módulo: van detrás de las tablas, en la zona que el
    /// cliente no puede escribir.
    pub fn dibujar(
        &mut self,
        gmc: &mut Gmc,
        motores: &mut Motores,
        cliente: u32,
        dibujo: &Cuadro,
    ) -> Result<u64, Fallo> {
        if self.incluidos.is_none() {
            return Err(Fallo::no_soportado("el dibujo sin la memoria de sus sombreadores"));
        }
        let e = self.espacios.get(&cliente).ok_or_else(|| argumento(format!("no existe el cliente {cliente}")))?;
        Clientes::comprobar_usos(e, &cuadro::usos(dibujo)?)?;
        // Las tablas van alineadas a 256 bytes, y su dirección se necesita antes
        // de armar las órdenes: se aparta lo más que puede ocupar un cuadro.
        const TABLAS: u64 = 64;
        self.apartar(gmc, motores, cliente, cuadro::PALABRAS_MAXIMAS)?;
        let e = self.espacios.get_mut(&cliente).ok_or_else(|| argumento(format!("no existe el cliente {cliente}")))?;
        e.usado = e.usado.next_multiple_of(TABLAS);
        let tablas_en = ORDENES_EN + e.usado * 4;
        let armado = cuadro::componer(dibujo, self.chip, INCLUIDOS_EN, tablas_en)?;
        let largo_de_tablas = (armado.tablas.len() as u64).next_multiple_of(TABLAS);
        let largo = (armado.ordenes.len() as u64).next_multiple_of(8);
        let e = self.espacios.get_mut(&cliente).ok_or_else(|| argumento(format!("no existe el cliente {cliente}")))?;
        let Some(t) = e.ordenes.tramos() else {
            return Err(Fallo::protocolo("las órdenes no están en memoria del sistema"));
        };
        for (n, &palabra) in armado.tablas.iter().enumerate() {
            t.escribir::<u32>((e.usado as usize + n) * 4, palabra);
        }
        e.usado += largo_de_tablas;
        self.lanzar(gmc, motores, cliente, Cola::Grafica, &armado.ordenes, largo)
    }

    /// Anota los trabajos que terminaron y los fallos de traducción. Da los
    /// avisos para el diario.
    pub fn recoger(&mut self, gmc: &Gmc, motores: &Motores) -> Vec<alloc::string::String> {
        // Primero qué terminó y después el fallo: así el de un trabajo ya
        // terminado está a la vista.
        let hechos: Vec<u64> = self
            .trabajos
            .iter()
            .filter(|(_, t)| t.fin.is_none() && motores.hecha(t.cola, t.tanda))
            .map(|(&n, _)| n)
            .collect();
        let mut avisos = Vec::new();
        if let Some((vmid, direccion, estado)) = gmc.fallo_de_programa() {
            let texto = format!("fallo de memoria del programa en {direccion:#x} (contexto {vmid}, estado {estado:#010x})");
            if let Some(e) = self.espacios.values_mut().find(|e| e.vmid == vmid) {
                e.fallo = Some(Fallo::nuevo(Causa::Argumento, texto.clone()));
            }
            avisos.push(texto);
        }
        for n in hechos {
            let Some(t) = self.trabajos.get_mut(&n) else { continue };
            t.fin = Some(self.espacios.get_mut(&t.cliente).and_then(|e| e.fallo.take()));
        }
        while self.trabajos.len() > RECORDADOS {
            let viejo = self
                .trabajos
                .iter()
                .find(|(_, t)| matches!(t.fin, Some(None)))
                .or_else(|| self.trabajos.iter().find(|(_, t)| t.fin.is_some()))
                .map(|(&n, _)| n);
            let Some(n) = viejo else { break };
            self.trabajos.remove(&n);
        }
        avisos
    }

    /// Una cola se va a reiniciar: lo que no terminó en ella se pierde. Hay que
    /// llamar antes a `recoger`, porque los números de tanda vuelven a empezar.
    pub fn cola_reiniciada(&mut self, cola: Cola) {
        for t in self.trabajos.values_mut() {
            if t.cola == cola && t.fin.is_none() {
                t.fin = Some(Some(Fallo::nuevo(Causa::PlazoVencido, "la cola se reinició: el trabajo pudo no hacerse")));
            }
        }
        for e in self.espacios.values_mut() {
            e.ultima[cola.numero()] = None;
        }
    }

    pub fn estado(&self, trabajo: u64) -> Result<EstadoTrabajo, Fallo> {
        match self.trabajos.get(&trabajo) {
            Some(t) => Ok(match &t.fin {
                None => EstadoTrabajo::EnCurso,
                Some(None) => EstadoTrabajo::Terminado,
                Some(Some(f)) => EstadoTrabajo::Fallido(f.clone()),
            }),
            // Los terminados más viejos se olvidan.
            None if trabajo > 0 && trabajo <= self.ultimo_trabajo => Ok(EstadoTrabajo::Terminado),
            None => Err(argumento(format!("no existe el trabajo {trabajo}"))),
        }
    }

    /// La cola y la tanda de un trabajo que todavía no terminó.
    pub fn tanda_de(&self, trabajo: u64) -> Option<(Cola, u32)> {
        self.trabajos.get(&trabajo).filter(|t| t.fin.is_none()).map(|t| (t.cola, t.tanda))
    }

    /// Vuelve a escribir los directorios, las tablas y los registros: al volver
    /// de dormir la memoria de video y los contextos pueden haberse perdido.
    /// Va después de encender el controlador de memoria.
    pub fn reponer(&mut self, gmc: &mut Gmc) -> Result<(), Fallo> {
        if self.chip == Chip::Kaveri {
            gmc.mmio.cambiar(CHUB_CONTROL, 1, 0);
        }
        for e in self.espacios.values_mut() {
            if let Almacen::Video { desde } = e.directorio.almacen {
                gmc.poner_cero(desde, e.directorio.largo);
            }
            for (&n, tabla) in &e.tablas {
                if let Almacen::Video { desde } = tabla.almacen {
                    gmc.poner_cero(desde, tabla.largo);
                }
                Clientes::escribir_entrada(gmc, &e.directorio, n, tabla.direccion | PTE_VALIDA);
            }
            Clientes::poner_ordenes(gmc, e, self.incluidos)?;
            for (&direccion, mapa) in &e.mapas {
                Clientes::entradas(gmc, &e.directorio, &mut e.tablas, direccion, mapa.paginas, |n| mapa.entrada(n))?;
            }
            gmc.directorio_de(e.vmid, e.directorio.direccion);
        }
        gmc.actualizar_tablas()
    }
}
