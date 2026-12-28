//! El volumen montado. Un nodo es la dirección de la entrada de archivo de un
//! objeto: partición en los 32 bits altos y bloque en los bajos.

use alloc::vec;
use alloc::vec::Vec;

use comun::archivos::{
    Aparato, Atributos, Cambios, Capacidades, Desenlace, EntradaDirectorio, ErrorArchivos, Etiqueta, InfoVolumen, LecturaDirectorio,
    Nodo, NodoNuevo, OpcionesMontaje, Permisos, SistemaArchivos, Tiempo, TipoNodo,
};
use comun::bloques::{AparatoBloques, ErrorBloques};

use crate::formato::{cs0, dstring, entidad, etiqueta, fecha, id, u16_en, u32_en, u64_en};

type R<T> = Result<T, ErrorArchivos>;

const MAX_DIRECTORIO: u64 = 32 * 1024 * 1024;
const MAX_TROZOS: usize = 65536;
const MAX_TABLA: u64 = 16 * 1024 * 1024;
const ANCLA: u64 = 256;

fn corrupto(texto: &'static str, numero: u64) -> ErrorArchivos {
    ErrorArchivos::Corrupto { texto, numero }
}

fn leer_en<B: AparatoBloques>(aparato: &mut B, mut posicion: u64, mut destino: &mut [u8]) -> R<()> {
    let tamano = aparato.tamano_bloque();
    let mut suelto = Vec::new();
    while !destino.is_empty() {
        let bloque = posicion / tamano as u64;
        let dentro = (posicion % tamano as u64) as usize;
        let n = if dentro == 0 && destino.len() >= tamano {
            let n = destino.len() - destino.len() % tamano;
            aparato.leer(bloque, &mut destino[..n]).map_err(ErrorArchivos::Bloques)?;
            n
        } else {
            suelto.resize(tamano, 0);
            aparato.leer(bloque, &mut suelto).map_err(ErrorArchivos::Bloques)?;
            let n = destino.len().min(tamano - dentro);
            destino[..n].copy_from_slice(&suelto[dentro..dentro + n]);
            n
        };
        destino = &mut destino[n..];
        posicion = posicion.checked_add(n as u64).ok_or_else(|| corrupto("posición fuera de rango", posicion))?;
    }
    Ok(())
}

/// Un tramo de un archivo: `bloque` es `None` si no está grabado (se lee ceros).
#[derive(Clone, Copy, Debug)]
struct Trozo {
    particion: u16,
    bloque: Option<u32>,
    largo: u64,
}

/// Cómo se llega de un bloque lógico a un sector.
enum Particion {
    Fisica { comienzo: u64, largo: u64 },
    /// CD-RW y DVD-RW: algunos paquetes están cambiados de sitio.
    Reserva { comienzo: u64, largo: u64, paquete: u32, cambios: Vec<(u32, u32)> },
    /// Medios que se escriben una vez: una tabla dice dónde quedó cada bloque.
    Virtual { base: usize, tabla: Vec<u32> },
    /// Los metadatos viven en un archivo de una partición física.
    Metadatos { base: usize, trozos: Vec<Trozo> },
}

pub struct Volumen<B: AparatoBloques> {
    aparato: B,
    /// Bytes de un bloque lógico, que es también el del sector.
    bloque: u64,
    particiones: Vec<Particion>,
    raiz: Nodo,
    etiqueta: Etiqueta,
}

/// Lo que dice una entrada de archivo.
struct Ficha {
    tipo: u8,
    banderas: u16,
    dueno: u32,
    grupo: u32,
    permisos: u32,
    enlaces: u16,
    tamano: u64,
    bloques: u64,
    acceso: Tiempo,
    modificacion: Tiempo,
    cambio: Tiempo,
    creacion: Tiempo,
    /// Los datos van dentro de la propia entrada.
    dentro: Option<Vec<u8>>,
    trozos: Vec<Trozo>,
    atributos: Vec<u8>,
}

/// Un fallo de lectura, para probar con otra copia. Lo que todavía no llegó
/// (`Pendiente`) no es un fallo: sale tal cual, y todo se repite.
fn otra_copia<T>(r: R<T>) -> R<Option<T>> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(e @ ErrorArchivos::Bloques(ErrorBloques::Pendiente)) => Err(e),
        Err(_) => Ok(None),
    }
}

/// Busca el ancla y devuelve (tamaño de sector, extensiones de la secuencia de
/// descriptores principal y de reserva).
///
/// `sesion` es el primer sector (de 2048) de la última sesión: su ancla va 256
/// después, o 512 si el disco quedó abierto. Las direcciones que da siguen
/// contando desde el principio del disco (I-129).
fn ancla<B: AparatoBloques>(aparato: &mut B, sesion: u64) -> R<Option<(u64, [(u64, u64); 2])>> {
    let total = aparato.cantidad_bloques().saturating_mul(aparato.tamano_bloque() as u64);
    for sector in [2048u64, 512, 4096, 1024] {
        let ultimo = (total / sector).saturating_sub(1);
        // Solo un disco óptico, de sectores de 2048, tiene sesiones.
        let desde = if sector == 2048 { sesion } else { 0 };
        let abierto = if desde == 0 { ANCLA } else { desde + 2 * ANCLA };
        for lugar in [desde + ANCLA, ultimo.saturating_sub(ANCLA), ultimo, abierto] {
            let mut b = vec![0u8; 512];
            if otra_copia(leer_en(aparato, lugar.saturating_mul(sector), &mut b))?.is_none() {
                continue;
            }
            if etiqueta(&b) == Some(id::ANCLA) && u64::from(u32_en(&b, 12)) == lugar {
                let tramo = |d| (u64::from(u32_en(&b, d + 4)), u64::from(u32_en(&b, d)));
                return Ok(Some((sector, [tramo(16), tramo(24)])));
            }
        }
    }
    Ok(None)
}

pub fn reconocer<B: AparatoBloques>(aparato: &mut B) -> bool {
    reconocer_sesion(aparato, 0)
}

/// Como `reconocer`, en la sesión que empieza en ese sector.
pub fn reconocer_sesion<B: AparatoBloques>(aparato: &mut B, sesion: u32) -> bool {
    ancla(aparato, u64::from(sesion)).is_ok_and(|a| a.is_some())
}

/// Lo que se junta de la secuencia de descriptores.
#[derive(Default)]
struct Secuencia {
    /// (número, comienzo, largo, número de secuencia).
    particiones: Vec<(u16, u64, u64, u32)>,
    logico: Option<(u32, Vec<u8>)>,
}

fn secuencia<B: AparatoBloques>(aparato: &mut B, sector: u64, (lugar, bytes): (u64, u64)) -> R<Secuencia> {
    let mut s = Secuencia::default();
    for n in 0..(bytes / sector).min(256) {
        let mut b = vec![0u8; sector as usize];
        leer_en(aparato, (lugar + n) * sector, &mut b)?;
        let orden = u32_en(&b, 16);
        match etiqueta(&b) {
            Some(id::PARTICION) => {
                let numero = u16_en(&b, 22);
                let nueva = (numero, u64::from(u32_en(&b, 188)), u64::from(u32_en(&b, 192)), orden);
                match s.particiones.iter_mut().find(|p| p.0 == numero) {
                    Some(p) if p.3 <= orden => *p = nueva,
                    Some(_) => {}
                    None => s.particiones.push(nueva),
                }
            }
            Some(id::VOLUMEN_LOGICO) if s.logico.as_ref().is_none_or(|l| l.0 <= orden) => s.logico = Some((orden, b)),
            Some(id::FIN) => break,
            _ => {}
        }
    }
    Ok(s)
}

pub fn montar<B: AparatoBloques>(mut aparato: B, opciones: OpcionesMontaje) -> R<Volumen<B>> {
    let Some((sector, secuencias)) = ancla(&mut aparato, u64::from(opciones.sesion))? else {
        return Err(corrupto("no hay ancla de UDF", u64::from(opciones.sesion) + ANCLA));
    };
    let completa = |s: &Secuencia| s.logico.is_some() && !s.particiones.is_empty();
    let mut s = otra_copia(secuencia(&mut aparato, sector, secuencias[0]))?.unwrap_or_default();
    if !completa(&s) {
        s = secuencia(&mut aparato, sector, secuencias[1])?;
    }
    let Some((_, lvd)) = s.logico.take() else { return Err(corrupto("no hay descriptor de volumen lógico", 0)) };
    let bloque = u64::from(u32_en(&lvd, 212));
    if bloque != sector {
        return Err(corrupto("el bloque lógico no mide lo que el sector", bloque));
    }
    let etiqueta_vol = dstring(lvd.get(84..212).unwrap_or(&[]));
    let mut v = Volumen { aparato, bloque, particiones: Vec::new(), raiz: 0, etiqueta: Etiqueta::nueva(&etiqueta_vol) };

    // Las particiones del volumen, en el orden de la tabla: ese es su número.
    let cuantas = u32_en(&lvd, 268).min(8);
    let mut d = 440;
    let mut pendientes = Vec::new();
    for _ in 0..cuantas {
        let tipo = lvd.get(d).copied().unwrap_or(0);
        let largo = usize::from(lvd.get(d + 1).copied().unwrap_or(0));
        let mapa = lvd.get(d..d + largo).filter(|_| largo >= 6).ok_or_else(|| corrupto("tabla de particiones no válida", d as u64))?;
        d += largo;
        let numero = u16_en(mapa, if tipo == 1 { 4 } else { 38 });
        let fisica = s.particiones.iter().find(|p| p.0 == numero).copied();
        let Some((_, comienzo, sectores, _)) = fisica else { return Err(corrupto("falta el descriptor de una partición", u64::from(numero))) };
        match (tipo, entidad(mapa.get(4..36).unwrap_or(&[]))) {
            (1, _) => v.particiones.push(Particion::Fisica { comienzo, largo: sectores }),
            (2, b"*UDF Sparable Partition") => {
                let paquete = u32::from(u16_en(mapa, 40)).max(1);
                let cambios = v.tabla_de_reserva(mapa)?;
                v.particiones.push(Particion::Reserva { comienzo, largo: sectores, paquete, cambios });
            }
            (2, nombre @ (b"*UDF Virtual Partition" | b"*UDF Metadata Partition")) => {
                pendientes.push((v.particiones.len(), numero, nombre == b"*UDF Metadata Partition", mapa.to_vec(), comienzo, sectores));
                // Ocupa su lugar hasta que estén las físicas.
                v.particiones.push(Particion::Fisica { comienzo, largo: sectores });
            }
            _ => return Err(ErrorArchivos::NoSoportado),
        }
    }
    for (lugar, numero, metadatos, mapa, _, sectores) in pendientes {
        // La física de debajo es la otra entrada con el mismo número.
        let base = v
            .particiones
            .iter()
            .enumerate()
            .find(|(i, p)| *i != lugar && matches!(p, Particion::Fisica { .. } | Particion::Reserva { .. }) && {
                let inicio = match p {
                    Particion::Fisica { comienzo, .. } | Particion::Reserva { comienzo, .. } => *comienzo,
                    _ => 0,
                };
                s.particiones.iter().any(|x| x.0 == numero && x.1 == inicio)
            })
            .map(|(i, _)| i)
            .ok_or_else(|| corrupto("una partición virtual sin física debajo", u64::from(numero)))?;
        let nueva = if metadatos {
            // El archivo de metadatos y, si no sirve, su espejo.
            let principal = match otra_copia(v.ficha(base as u16, u32_en(&mapa, 40)))? {
                Some(f) => f,
                None => v.ficha(base as u16, u32_en(&mapa, 44))?,
            };
            Particion::Metadatos { base, trozos: principal.trozos }
        } else {
            Particion::Virtual { base, tabla: v.tabla_virtual(base as u16, sectores)? }
        };
        v.particiones[lugar] = nueva;
    }

    // El conjunto de archivos y, de él, la raíz.
    let (fsd_bloque, fsd_particion) = (u32_en(&lvd, 252), u16_en(&lvd, 256));
    let fsd = v.leer_bloque(fsd_particion, fsd_bloque)?;
    if etiqueta(&fsd) != Some(id::CONJUNTO_ARCHIVOS) {
        return Err(corrupto("no está el conjunto de archivos", u64::from(fsd_bloque)));
    }
    v.raiz = nodo(u16_en(&fsd, 408), u32_en(&fsd, 404));
    Ok(v)
}

fn nodo(particion: u16, bloque: u32) -> Nodo {
    u64::from(particion) << 32 | u64::from(bloque)
}

/// Las extensiones de `zona`: cortas (8 bytes) o largas (16).
fn extensiones(zona: &[u8], larga: bool, propia: u16) -> impl Iterator<Item = (u32, u32, u16)> + '_ {
    zona.chunks_exact(if larga { 16 } else { 8 }).map(move |e| {
        let particion = if larga { u16_en(e, 8) } else { propia };
        (u32_en(e, 0), u32_en(e, 4), particion)
    })
}

impl<B: AparatoBloques> Volumen<B> {
    pub fn en_aparato(self) -> B {
        self.aparato
    }

    fn sector_de(&self, particion: u16, bloque: u32) -> R<u64> {
        let fuera = || corrupto("un bloque fuera de su partición", u64::from(bloque));
        let dentro = u64::from(bloque);
        match self.particiones.get(usize::from(particion)).ok_or_else(|| corrupto("partición que no existe", u64::from(particion)))? {
            Particion::Fisica { comienzo, largo } => (dentro < *largo).then(|| comienzo + dentro).ok_or_else(fuera),
            Particion::Reserva { comienzo, largo, paquete, cambios } => {
                if dentro >= *largo {
                    return Err(fuera());
                }
                let principio = bloque - bloque % paquete;
                Ok(match cambios.iter().find(|c| c.0 == principio) {
                    Some(c) => u64::from(c.1) + u64::from(bloque % paquete),
                    None => comienzo + dentro,
                })
            }
            Particion::Virtual { base, tabla } => {
                let real = *tabla.get(bloque as usize).filter(|r| **r != u32::MAX).ok_or_else(fuera)?;
                // La base siempre es física: no hay ciclo.
                self.sector_de(*base as u16, real)
            }
            Particion::Metadatos { base, trozos } => {
                let mut resto = dentro;
                for t in trozos {
                    let n = t.largo.div_ceil(self.bloque);
                    if resto < n {
                        let real = t.bloque.and_then(|b| b.checked_add(resto as u32)).ok_or_else(fuera)?;
                        return self.sector_de(*base as u16, real);
                    }
                    resto -= n;
                }
                Err(fuera())
            }
        }
    }

    fn leer_bloque(&mut self, particion: u16, bloque: u32) -> R<Vec<u8>> {
        let sector = self.sector_de(particion, bloque)?;
        let mut b = vec![0u8; self.bloque as usize];
        leer_en(&mut self.aparato, sector.saturating_mul(self.bloque), &mut b)?;
        Ok(b)
    }

    /// La tabla de paquetes cambiados (UDF 2.2.12), de la primera copia buena.
    fn tabla_de_reserva(&mut self, mapa: &[u8]) -> R<Vec<(u32, u32)>> {
        let cuantas = usize::from(mapa.get(42).copied().unwrap_or(0)).min(4);
        let largo = u64::from(u32_en(mapa, 44));
        if largo < 56 || largo > MAX_TABLA {
            return Err(corrupto("tabla de reserva de largo no válido", largo));
        }
        for i in 0..cuantas {
            let mut t = vec![0u8; largo as usize];
            if otra_copia(leer_en(&mut self.aparato, u64::from(u32_en(mapa, 48 + 4 * i)) * self.bloque, &mut t))?.is_none() {
                continue;
            }
            if etiqueta(&t) != Some(0) || entidad(&t[16..48]) != b"*UDF Sparing Table" {
                continue;
            }
            let n = usize::from(u16_en(&t, 48));
            return Ok(t[56..]
                .chunks_exact(8)
                .take(n)
                .map(|e| (u32_en(e, 0), u32_en(e, 4)))
                // Los de 0xFFFFFFF0 en adelante no cambian nada.
                .filter(|e| e.0 < 0xffff_fff0)
                .collect());
        }
        Err(corrupto("ninguna copia de la tabla de reserva se puede leer", 0))
    }

    /// La VAT de UDF 2.00 en adelante: su entrada es lo último que se grabó.
    fn tabla_virtual(&mut self, base: u16, sectores: u64) -> R<Vec<u32>> {
        let total = self.aparato.cantidad_bloques().saturating_mul(self.aparato.tamano_bloque() as u64) / self.bloque;
        let inicio = self.sector_de(base, 0)?;
        let ultimo = total.saturating_sub(inicio).min(sectores).saturating_sub(1);
        // Tras el último dato puede haber sectores de enlace que no se leen.
        for bloque in (ultimo.saturating_sub(512)..=ultimo).rev() {
            let Some(ficha) = otra_copia(self.ficha(base, bloque as u32))? else { continue };
            // Tipo 248: VAT. La de UDF 1.50 (tipo 0) no se lee.
            if ficha.tipo != 248 {
                continue;
            }
            if ficha.tamano > MAX_TABLA {
                return Err(corrupto("VAT demasiado grande", ficha.tamano));
            }
            let mut datos = vec![0u8; ficha.tamano as usize];
            self.leer_ficha(&ficha, 0, &mut datos)?;
            let cabeza = usize::from(u16_en(&datos, 0));
            let entradas = datos.get(cabeza..).filter(|_| cabeza >= 152).ok_or_else(|| corrupto("cabecera de VAT no válida", cabeza as u64))?;
            return Ok(entradas.chunks_exact(4).map(|e| u32_en(e, 0)).collect());
        }
        Err(ErrorArchivos::NoSoportado)
    }

    /// Lee la entrada de archivo que está en ese bloque.
    fn ficha(&mut self, particion: u16, bloque: u32) -> R<Ficha> {
        let b = self.leer_bloque(particion, bloque)?;
        let extendida = match etiqueta(&b) {
            Some(id::ENTRADA) => false,
            Some(id::ENTRADA_EXTENDIDA) => true,
            _ => return Err(ErrorArchivos::NodoInvalido),
        };
        // La estrategia 4 es la de todos; las de entradas indirectas no.
        if u16_en(&b, 20) != 4 {
            return Err(ErrorArchivos::NoSoportado);
        }
        let banderas = u16_en(&b, 34);
        // Desplazamientos de cada forma de la entrada.
        let (fija, l_atributos, tiempos, creacion, bloques): (usize, _, _, _, _) =
            if extendida { (216, 208, [80, 92, 116], Some(104), 72) } else { (176, 168, [72, 84, 96], None, 64) };
        let atributos_n = u32_en(&b, l_atributos) as usize;
        let descriptores_n = u32_en(&b, l_atributos + 4) as usize;
        let zona = fija
            .checked_add(atributos_n)
            .and_then(|i| Some(i..i.checked_add(descriptores_n)?))
            .filter(|r| r.end <= b.len())
            .ok_or_else(|| corrupto("entrada de archivo con largos imposibles", u64::from(bloque)))?;
        let modificacion = fecha(&b[tiempos[1]..]);
        let mut ficha = Ficha {
            tipo: b[27],
            banderas,
            dueno: u32_en(&b, 36),
            grupo: u32_en(&b, 40),
            permisos: u32_en(&b, 44),
            enlaces: u16_en(&b, 48),
            tamano: u64_en(&b, 56),
            bloques: u64_en(&b, bloques),
            acceso: fecha(&b[tiempos[0]..]),
            modificacion,
            cambio: fecha(&b[tiempos[2]..]),
            creacion: creacion.map_or(modificacion, |d| fecha(&b[d..])),
            dentro: None,
            trozos: Vec::new(),
            atributos: b[fija..zona.start].to_vec(),
        };
        let larga = match banderas & 7 {
            0 => false,
            1 => true,
            3 => {
                ficha.dentro = Some(b[zona].to_vec());
                return Ok(ficha);
            }
            // Las extensiones extendidas no las usa UDF.
            _ => return Err(ErrorArchivos::NoSoportado),
        };
        let mut lista = b[zona].to_vec();
        let mut propia = particion;
        let mut saltos = 0;
        'listas: loop {
            let mut sigue = None;
            for (largo, donde, p) in extensiones(&lista, larga, propia) {
                let bytes = u64::from(largo & 0x3fff_ffff);
                if bytes == 0 {
                    break 'listas;
                }
                match largo >> 30 {
                    // 3: aquí sigue la lista de extensiones.
                    3 => {
                        sigue = Some((p, donde));
                        break;
                    }
                    clase => ficha.trozos.push(Trozo { particion: p, bloque: (clase == 0).then_some(donde), largo: bytes }),
                }
                if ficha.trozos.len() > MAX_TROZOS {
                    return Err(corrupto("archivo con demasiadas extensiones", u64::from(bloque)));
                }
            }
            let Some((p, donde)) = sigue else { break };
            saltos += 1;
            let mas = self.leer_bloque(p, donde)?;
            if etiqueta(&mas) != Some(id::MAS_DESCRIPTORES) || saltos > 1024 {
                return Err(corrupto("cadena de extensiones no válida", u64::from(donde)));
            }
            let n = u32_en(&mas, 20) as usize;
            lista = mas.get(24..24usize.saturating_add(n)).ok_or_else(|| corrupto("extensiones que no caben", u64::from(donde)))?.to_vec();
            propia = p;
        }
        Ok(ficha)
    }

    fn ficha_de(&mut self, n: Nodo) -> R<Ficha> {
        self.ficha((n >> 32) as u16, n as u32)
    }

    fn leer_ficha(&mut self, f: &Ficha, posicion: u64, destino: &mut [u8]) -> R<usize> {
        let quedan = f.tamano.saturating_sub(posicion);
        let n = destino.len().min(usize::try_from(quedan).unwrap_or(usize::MAX));
        let destino = &mut destino[..n];
        if let Some(d) = &f.dentro {
            let desde = d.len().min(posicion as usize);
            let hay = (d.len() - desde).min(n);
            destino[..hay].copy_from_slice(&d[desde..desde + hay]);
            destino[hay..].fill(0);
            return Ok(n);
        }
        destino.fill(0);
        let (mut antes, mut hecho) = (0u64, 0usize);
        for t in &f.trozos {
            let fin = antes.saturating_add(t.largo);
            // Bloque a bloque: en una partición virtual no van seguidos.
            while hecho < n && posicion + (hecho as u64) < fin {
                let dentro = posicion + hecho as u64 - antes;
                let resto_bloque = self.bloque - dentro % self.bloque;
                let cuanto = (n - hecho).min(resto_bloque.min(t.largo - dentro) as usize);
                if let Some(b) = t.bloque {
                    let logico = u32::try_from(dentro / self.bloque).ok().and_then(|x| b.checked_add(x));
                    let logico = logico.ok_or_else(|| corrupto("extensión fuera de rango", u64::from(b)))?;
                    let sector = self.sector_de(t.particion, logico)?;
                    let donde = sector.saturating_mul(self.bloque) + dentro % self.bloque;
                    leer_en(&mut self.aparato, donde, &mut destino[hecho..hecho + cuanto])?;
                }
                hecho += cuanto;
            }
            antes = fin;
        }
        Ok(n)
    }

    /// Las entradas de un directorio: (desplazamiento, características, nodo,
    /// nombre).
    fn listar(&mut self, directorio: Nodo) -> R<Vec<(u64, u8, Nodo, Vec<u8>)>> {
        let f = self.ficha_de(directorio)?;
        if f.tipo != 4 {
            return Err(ErrorArchivos::NoEsDirectorio);
        }
        if f.tamano > MAX_DIRECTORIO {
            return Err(corrupto("directorio demasiado grande", f.tamano));
        }
        let mut datos = vec![0u8; f.tamano as usize];
        self.leer_ficha(&f, 0, &mut datos)?;
        let mut lista = Vec::new();
        let mut d = 0;
        while d + 38 <= datos.len() {
            let e = &datos[d..];
            let (nombre_n, uso_n) = (usize::from(e[19]), usize::from(u16_en(e, 36)));
            if etiqueta(e) != Some(id::IDENTIFICADOR) {
                return Err(corrupto("entrada de directorio no válida", d as u64));
            }
            let comienzo = 38 + uso_n;
            let nombre = e.get(comienzo..comienzo + nombre_n).ok_or_else(|| corrupto("nombre que no cabe", d as u64))?;
            lista.push((d as u64, e[18], nodo(u16_en(e, 28), u32_en(e, 24)), cs0(nombre)));
            d += (comienzo + nombre_n).next_multiple_of(4);
        }
        Ok(lista)
    }

    /// El destino de un enlace: componentes de ruta (ECMA-167, 4/14.16).
    fn destino_de(&mut self, f: &Ficha) -> R<Vec<u8>> {
        if f.tamano > 4096 {
            return Err(corrupto("enlace simbólico demasiado largo", f.tamano));
        }
        let mut datos = vec![0u8; f.tamano as usize];
        self.leer_ficha(f, 0, &mut datos)?;
        let mut ruta = Vec::new();
        let mut c = datos.as_slice();
        while c.len() >= 4 {
            let (tipo, largo) = (c[0], usize::from(c[1]));
            let Some(texto) = c.get(4..4 + largo) else { break };
            c = &c[4 + largo..];
            if !ruta.is_empty() && ruta.last() != Some(&b'/') {
                ruta.push(b'/');
            }
            match tipo {
                1 | 2 => {
                    ruta.clear();
                    ruta.push(b'/');
                }
                3 => ruta.extend_from_slice(b".."),
                4 => ruta.push(b'.'),
                5 => ruta.extend_from_slice(&cs0(texto)),
                _ => {}
            }
        }
        Ok(ruta)
    }
}

/// Mayor y menor de un aparato, del atributo extendido «Device Specification».
fn aparato_de(atributos: &[u8]) -> Option<Aparato> {
    // Tras la cabecera (etiqueta y dos posiciones) van los atributos seguidos.
    let mut a = atributos.get(24..)?;
    while a.len() >= 12 {
        let (tipo, largo) = (u32_en(a, 0), u32_en(a, 8) as usize);
        if largo < 12 || largo > a.len() {
            return None;
        }
        if tipo == 12 && largo >= 24 {
            return Some(Aparato { mayor: u32_en(a, 16), menor: u32_en(a, 20) });
        }
        a = &a[largo..];
    }
    None
}

fn tipo_nodo(tipo: u8) -> TipoNodo {
    match tipo {
        4 => TipoNodo::Directorio,
        6 => TipoNodo::AparatoBloques,
        7 => TipoNodo::AparatoCaracteres,
        9 => TipoNodo::Tuberia,
        10 => TipoNodo::Enchufe,
        12 => TipoNodo::EnlaceSimbolico,
        _ => TipoNodo::Archivo,
    }
}

/// Características de una entrada de directorio.
const DIRECTORIO: u8 = 0x02;
const BORRADA: u8 = 0x04;
const PADRE: u8 = 0x08;

impl<B: AparatoBloques> SistemaArchivos for Volumen<B> {
    fn raiz(&self) -> Nodo {
        self.raiz
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades(
            Capacidades::ENLACES_SIMBOLICOS.0
                | Capacidades::PERMISOS.0
                | Capacidades::DUENOS.0
                | Capacidades::APARATOS.0
                | Capacidades::MAYUSCULAS.0
                | Capacidades::PRESERVA_MAYUSCULAS.0
                | Capacidades::TIEMPOS_FINOS.0
                | Capacidades::HUECOS.0,
        )
    }

    fn info_volumen(&mut self) -> R<InfoVolumen> {
        let total = self.aparato.cantidad_bloques().saturating_mul(self.aparato.tamano_bloque() as u64) / self.bloque;
        Ok(InfoVolumen {
            formato: "udf",
            tamano_bloque: self.bloque as u32,
            bloques_totales: total,
            bloques_libres: 0,
            bloques_disponibles: 0,
            nodos_totales: 0,
            nodos_libres: 0,
            nombre_maximo: 254,
            tamano_maximo_archivo: total.saturating_mul(self.bloque),
            solo_lectura: true,
            identificador: None,
            etiqueta: Some(self.etiqueta),
        })
    }

    fn solo_lectura(&self) -> bool {
        true
    }

    fn poner_hora(&mut self, _ahora: Tiempo) {}

    fn vaciar(&mut self) -> R<()> {
        Ok(())
    }

    fn buscar(&mut self, directorio: Nodo, nombre: &[u8]) -> R<Nodo> {
        let lista = self.listar(directorio)?;
        if nombre == b"." {
            return Ok(directorio);
        }
        lista
            .into_iter()
            .find(|e| {
                if nombre == b".." {
                    e.1 & PADRE != 0
                } else {
                    e.1 & (PADRE | BORRADA) == 0 && e.3 == nombre
                }
            })
            .map(|e| e.2)
            .ok_or(ErrorArchivos::NoExiste)
    }

    fn atributos(&mut self, n: Nodo) -> R<Atributos> {
        let f = self.ficha_de(n)?;
        let tipo = tipo_nodo(f.tipo);
        // Tres grupos de cinco bits (otros, grupo, dueño); los tres bajos de
        // cada uno son ejecutar, escribir y leer.
        let p = f.permisos;
        let mut modo = (p & 7) | (p >> 5 & 7) << 3 | (p >> 10 & 7) << 6;
        // Banderas de la entrada: 0x40 SUID, 0x80 SGID, 0x100 pegajoso.
        modo |= u32::from(f.banderas & 0x40 != 0) << 11 | u32::from(f.banderas & 0x80 != 0) << 10 | u32::from(f.banderas & 0x100 != 0) << 9;
        let tamano = if tipo == TipoNodo::EnlaceSimbolico { self.destino_de(&f)?.len() as u64 } else { f.tamano };
        let aparato = if matches!(tipo, TipoNodo::AparatoBloques | TipoNodo::AparatoCaracteres) { aparato_de(&f.atributos) } else { None };
        // -1 es «sin dueño».
        let quien = |v: u32| if v == u32::MAX { 0 } else { v };
        Ok(Atributos {
            nodo: n,
            tipo,
            permisos: Permisos::desde_bits(modo as u16),
            dueno: quien(f.dueno),
            grupo: quien(f.grupo),
            tamano,
            enlaces: u32::from(f.enlaces.max(1)),
            bloques: f.bloques.saturating_mul(self.bloque / 512),
            aparato,
            acceso: f.acceso,
            modificacion: f.modificacion,
            cambio: f.cambio,
            creacion: f.creacion,
        })
    }

    fn leer_simbolico(&mut self, n: Nodo, destino: &mut [u8]) -> R<usize> {
        let f = self.ficha_de(n)?;
        if f.tipo != 12 {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        let ruta = self.destino_de(&f)?;
        let largo = destino.len().min(ruta.len());
        destino[..largo].copy_from_slice(&ruta[..largo]);
        Ok(largo)
    }

    /// Posiciones: 0 es «.», 1 es «..» y el resto, 2 más el desplazamiento.
    fn leer_directorio(
        &mut self,
        directorio: Nodo,
        posicion: u64,
        entrega: &mut dyn FnMut(EntradaDirectorio<'_>) -> bool,
    ) -> R<LecturaDirectorio> {
        let lista = self.listar(directorio)?;
        let padre = lista.iter().find(|e| e.1 & PADRE != 0).map_or(directorio, |e| e.2);
        let mut entregadas = 0;
        for (lugar, n, nombre) in [(0, directorio, &b"."[..]), (1, padre, &b".."[..])] {
            if posicion > lugar {
                continue;
            }
            if !entrega(EntradaDirectorio { nodo: n, tipo: TipoNodo::Directorio, nombre }) {
                return Ok(LecturaDirectorio { siguiente: lugar, termino: false, entregadas });
            }
            entregadas += 1;
        }
        let mut fin = 2;
        for (d, caracteristicas, n, nombre) in lista {
            let lugar = 2 + d;
            fin = lugar + 1;
            if lugar < posicion || caracteristicas & (PADRE | BORRADA) != 0 {
                continue;
            }
            let tipo = if caracteristicas & DIRECTORIO != 0 {
                TipoNodo::Directorio
            } else {
                tipo_nodo(self.ficha_de(n)?.tipo)
            };
            if !entrega(EntradaDirectorio { nodo: n, tipo, nombre: &nombre }) {
                return Ok(LecturaDirectorio { siguiente: lugar, termino: false, entregadas });
            }
            entregadas += 1;
        }
        Ok(LecturaDirectorio { siguiente: fin.max(posicion), termino: true, entregadas })
    }

    fn leer(&mut self, n: Nodo, posicion: u64, destino: &mut [u8]) -> R<usize> {
        let f = self.ficha_de(n)?;
        if f.tipo == 4 {
            return Err(ErrorArchivos::EsDirectorio);
        }
        self.leer_ficha(&f, posicion, destino)
    }

    fn escribir(&mut self, _nodo: Nodo, _posicion: u64, _origen: &[u8]) -> R<usize> {
        Err(ErrorArchivos::SoloLectura)
    }

    fn truncar(&mut self, _nodo: Nodo, _tamano: u64) -> R<()> {
        Err(ErrorArchivos::SoloLectura)
    }

    fn cambiar_atributos(&mut self, _nodo: Nodo, _cambios: &Cambios) -> R<Atributos> {
        Err(ErrorArchivos::SoloLectura)
    }

    fn crear(&mut self, _directorio: Nodo, _nombre: &[u8], _nuevo: &NodoNuevo) -> R<Nodo> {
        Err(ErrorArchivos::SoloLectura)
    }

    fn crear_simbolico(&mut self, _directorio: Nodo, _nombre: &[u8], _destino: &[u8], _dueno: u32, _grupo: u32) -> R<Nodo> {
        Err(ErrorArchivos::SoloLectura)
    }

    fn enlazar(&mut self, _directorio: Nodo, _nombre: &[u8], _nodo: Nodo) -> R<()> {
        Err(ErrorArchivos::SoloLectura)
    }

    fn desenlazar(&mut self, _directorio: Nodo, _nombre: &[u8]) -> R<Desenlace> {
        Err(ErrorArchivos::SoloLectura)
    }

    fn quitar_directorio(&mut self, _directorio: Nodo, _nombre: &[u8]) -> R<Desenlace> {
        Err(ErrorArchivos::SoloLectura)
    }

    fn renombrar(&mut self, _origen: Nodo, _nombre: &[u8], _destino: Nodo, _nuevo: &[u8]) -> R<Option<Desenlace>> {
        Err(ErrorArchivos::SoloLectura)
    }

    fn liberar(&mut self, _nodo: Nodo) -> R<()> {
        Err(ErrorArchivos::SoloLectura)
    }
}
