//! Lo que va en el cuerpo de los mensajes que no caben en una estructura fija:
//! las órdenes crudas y sus respuestas, la salud y el detalle de una unidad.
//! Lo escriben y lo leen el cliente y el servicio con estas mismas funciones.
//!
//! Todo número va en 8 bytes (little endian); un texto o unos bytes, con su
//! largo delante.

use alloc::string::String;
use alloc::vec::Vec;

use crate::{Cruda, InfoUnidad, ProtocoloAta, RegistrosAta, RespuestaCruda, Salud, Sentido, TipoUnidad, Transporte};

#[derive(Default)]
pub struct Escritor(pub Vec<u8>);

impl Escritor {
    fn n(&mut self, v: impl Into<u64>) {
        self.0.extend_from_slice(&v.into().to_le_bytes());
    }

    pub fn bytes(&mut self, b: &[u8]) {
        self.n(b.len() as u64);
        self.0.extend_from_slice(b);
    }

    fn opcion(&mut self, v: Option<u64>) {
        self.n(v.is_some());
        self.n(v.unwrap_or(0));
    }
}

pub struct Lector<'a>(pub &'a [u8]);

impl<'a> Lector<'a> {
    fn n(&mut self) -> Option<u64> {
        let (v, resto) = self.0.split_first_chunk::<8>()?;
        self.0 = resto;
        Some(u64::from_le_bytes(*v))
    }

    /// Un número que tiene que caber en el tipo del campo.
    fn de<T: TryFrom<u64>>(&mut self) -> Option<T> {
        T::try_from(self.n()?).ok()
    }

    pub fn bytes(&mut self) -> Option<&'a [u8]> {
        let largo = self.de::<usize>()?;
        let (b, resto) = self.0.split_at_checked(largo)?;
        self.0 = resto;
        Some(b)
    }

    fn texto(&mut self) -> Option<String> {
        self.bytes().map(|b| String::from_utf8_lossy(b).into_owned())
    }

    fn opcion(&mut self) -> Option<Option<u64>> {
        let hay = self.n()? != 0;
        let v = self.n()?;
        Some(hay.then_some(v))
    }
}

fn poner_sentido(e: &mut Escritor, s: Sentido) {
    e.n(match s {
        Sentido::Ninguno => 0u64,
        Sentido::DelAparato => 1,
        Sentido::AlAparato => 2,
    });
}

fn sacar_sentido(l: &mut Lector<'_>) -> Option<Sentido> {
    Some(match l.n()? {
        0 => Sentido::Ninguno,
        1 => Sentido::DelAparato,
        2 => Sentido::AlAparato,
        _ => return None,
    })
}

fn poner_registros(e: &mut Escritor, r: &RegistrosAta) {
    e.n(r.orden);
    e.n(r.caracteristicas);
    e.n(r.cuenta);
    e.n(r.lba);
    e.n(r.aparato);
    e.n(r.auxiliar);
}

fn sacar_registros(l: &mut Lector<'_>) -> Option<RegistrosAta> {
    Some(RegistrosAta { orden: l.de()?, caracteristicas: l.de()?, cuenta: l.de()?, lba: l.n()?, aparato: l.de()?, auxiliar: l.de()? })
}

pub fn poner_cruda(e: &mut Escritor, c: &Cruda) {
    match c {
        Cruda::Ata { registros, protocolo, sentido, extendida } => {
            e.n(1u64);
            poner_registros(e, registros);
            e.n(match protocolo {
                ProtocoloAta::SinDatos => 0u64,
                ProtocoloAta::Pio => 1,
                ProtocoloAta::Dma => 2,
            });
            poner_sentido(e, *sentido);
            e.n(*extendida);
        }
        Cruda::Scsi { cdb, sentido } => {
            e.n(2u64);
            e.bytes(cdb);
            poner_sentido(e, *sentido);
        }
        Cruda::Nvme { administracion, codigo, espacio, cdw2, cdw3, cdw10_15, sentido } => {
            e.n(3u64);
            e.n(*administracion);
            e.n(*codigo);
            for v in [espacio, cdw2, cdw3].into_iter().chain(cdw10_15) {
                e.n(*v);
            }
            poner_sentido(e, *sentido);
        }
    }
}

pub fn sacar_cruda(l: &mut Lector<'_>) -> Option<Cruda> {
    Some(match l.n()? {
        1 => {
            let registros = sacar_registros(l)?;
            let protocolo = match l.n()? {
                0 => ProtocoloAta::SinDatos,
                1 => ProtocoloAta::Pio,
                2 => ProtocoloAta::Dma,
                _ => return None,
            };
            Cruda::Ata { registros, protocolo, sentido: sacar_sentido(l)?, extendida: l.n()? != 0 }
        }
        2 => Cruda::Scsi { cdb: l.bytes()?.to_vec(), sentido: sacar_sentido(l)? },
        3 => {
            let administracion = l.n()? != 0;
            let codigo = l.de()?;
            let mut palabras = [0u32; 9];
            for p in &mut palabras {
                *p = l.de()?;
            }
            let [espacio, cdw2, cdw3, a, b, c, d, f, g] = palabras;
            Cruda::Nvme { administracion, codigo, espacio, cdw2, cdw3, cdw10_15: [a, b, c, d, f, g], sentido: sacar_sentido(l)? }
        }
        _ => return None,
    })
}

pub fn poner_respuesta(e: &mut Escritor, r: &RespuestaCruda) {
    match r {
        RespuestaCruda::Ata(registros) => {
            e.n(1u64);
            poner_registros(e, registros);
        }
        RespuestaCruda::Scsi { estado, sentido, resto } => {
            e.n(2u64);
            e.n(*estado);
            e.bytes(sentido);
            e.n(*resto);
        }
        RespuestaCruda::Nvme { resultado, estado } => {
            e.n(3u64);
            e.n(*resultado);
            e.n(*estado);
        }
    }
}

pub fn sacar_respuesta(l: &mut Lector<'_>) -> Option<RespuestaCruda> {
    Some(match l.n()? {
        1 => RespuestaCruda::Ata(sacar_registros(l)?),
        2 => RespuestaCruda::Scsi { estado: l.de()?, sentido: l.bytes()?.to_vec(), resto: l.de()? },
        3 => RespuestaCruda::Nvme { resultado: l.n()?, estado: l.de()? },
        _ => return None,
    })
}

pub fn poner_salud(e: &mut Escritor, s: &Salud) {
    e.opcion(s.bien.map(u64::from));
    for t in [s.temperatura, s.temperatura_critica] {
        e.opcion(t.map(|t| i64::from(t) as u64));
    }
    for v in [s.desgaste, s.repuesto, s.repuesto_minimo] {
        e.opcion(v.map(u64::from));
    }
    for v in [s.horas, s.encendidos, s.apagones, s.errores_medio, s.reasignados] {
        e.opcion(v);
    }
    for v in [s.bytes_leidos, s.bytes_escritos] {
        e.opcion(v.map(|v| v as u64));
        e.n((v.unwrap_or(0) >> 64) as u64);
    }
    e.n(s.avisos.len() as u64);
    for a in &s.avisos {
        e.bytes(a.as_bytes());
    }
    e.n(s.otros.len() as u64);
    for (nombre, valor) in &s.otros {
        e.bytes(nombre.as_bytes());
        e.bytes(valor.as_bytes());
    }
}

pub fn sacar_salud(l: &mut Lector<'_>) -> Option<Salud> {
    let mut s = Salud { bien: l.opcion()?.map(|v| v != 0), ..Salud::default() };
    for t in [&mut s.temperatura, &mut s.temperatura_critica] {
        *t = l.opcion()?.map(|v| v as i64 as i32);
    }
    for v in [&mut s.desgaste, &mut s.repuesto, &mut s.repuesto_minimo] {
        *v = l.opcion()?.map(|v| v as u8);
    }
    for v in [&mut s.horas, &mut s.encendidos, &mut s.apagones, &mut s.errores_medio, &mut s.reasignados] {
        *v = l.opcion()?;
    }
    for v in [&mut s.bytes_leidos, &mut s.bytes_escritos] {
        let bajo = l.opcion()?;
        let alto = l.n()?;
        *v = bajo.map(|b| u128::from(alto) << 64 | u128::from(b));
    }
    for _ in 0..l.n()? {
        s.avisos.push(l.texto()?);
    }
    for _ in 0..l.n()? {
        s.otros.push((l.texto()?, l.texto()?));
    }
    Some(s)
}

const TRANSPORTES: [Transporte; 13] = [
    Transporte::Desconocido,
    Transporte::Sata,
    Transporte::Ide,
    Transporte::Sas,
    Transporte::Scsi,
    Transporte::Nvme,
    Transporte::Usb,
    Transporte::Sd,
    Transporte::Mmc,
    Transporte::Ufs,
    Transporte::Raid,
    Transporte::Disquete,
    Transporte::Virtual,
];

/// Todo lo de la unidad menos `limites` y `aviso`, que son entre el servicio y su
/// controlador.
pub fn poner_unidad(e: &mut Escritor, i: &InfoUnidad) {
    e.n(match i.tipo {
        TipoUnidad::Disco => 0u64,
        TipoUnidad::Optica => 1,
        TipoUnidad::Cinta => 2,
        TipoUnidad::Otra(n) => 0x100 | u64::from(n),
    });
    e.n(TRANSPORTES.iter().position(|t| *t == i.transporte).unwrap_or(0) as u64);
    e.n(i.lugar.puerto);
    e.n(i.lugar.objetivo);
    e.n(i.lugar.unidad);
    for t in [&i.fabricante, &i.modelo, &i.serie, &i.firmware] {
        e.bytes(t.as_bytes());
    }
    e.bytes(&i.identificador);
    e.n(i.sectores);
    let d = &i.descarte;
    for v in [
        i.tamano_sector, i.tamano_fisico, i.alineacion, i.optimo, i.metadatos, i.sabe, i.estado, i.rotacion, i.velocidad, i.cola,
        d.rangos, d.sectores, d.granularidad, d.alineacion, d.ceros,
    ] {
        e.n(v);
    }
    e.bytes(&i.identificacion);
    e.n(i.notas.len() as u64);
    for n in &i.notas {
        e.bytes(n.as_bytes());
    }
}

pub fn sacar_unidad(l: &mut Lector<'_>) -> Option<InfoUnidad> {
    let mut i = InfoUnidad::default();
    i.tipo = match l.n()? {
        0 => TipoUnidad::Disco,
        1 => TipoUnidad::Optica,
        2 => TipoUnidad::Cinta,
        n => TipoUnidad::Otra(n as u8),
    };
    i.transporte = *TRANSPORTES.get(l.de::<usize>()?)?;
    i.lugar.puerto = l.de()?;
    i.lugar.objetivo = l.de()?;
    i.lugar.unidad = l.n()?;
    for t in [&mut i.fabricante, &mut i.modelo, &mut i.serie, &mut i.firmware] {
        *t = l.texto()?;
    }
    i.identificador = l.bytes()?.to_vec();
    i.sectores = l.n()?;
    let d = &mut i.descarte;
    for v in [
        &mut i.tamano_sector, &mut i.tamano_fisico, &mut i.alineacion, &mut i.optimo, &mut i.metadatos, &mut i.sabe, &mut i.estado,
        &mut i.rotacion, &mut i.velocidad, &mut i.cola, &mut d.rangos, &mut d.sectores, &mut d.granularidad, &mut d.alineacion,
        &mut d.ceros,
    ] {
        *v = l.de()?;
    }
    i.identificacion = l.bytes()?.to_vec();
    for _ in 0..l.n()? {
        i.notas.push(l.texto()?);
    }
    Some(i)
}
