//! Los trabajos por pasos (sincronizar, reconstruir, comprobar) y los cambios
//! de miembros (repuestos, agregar, crecer).
//!
//! `avanzar` hace uno a la vez, en ese orden: primero deja coherentes las
//! copias y la paridad, luego rearma lo que falta y al final comprueba. El
//! punto por el que va queda en los superbloques cada tantos MiB, al terminar
//! y al detener.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use comun::bloques::AparatoBloques;

use crate::armado::{borrar_viejos, uuid_nuevo};
use crate::conjunto::{Comprobacion, Conjunto, Cual, TRAMO, calcular};
use crate::firmware::{Disco, miembro};
use crate::geometria::Geometria;
use crate::miembro::Miembro;
use crate::superbloque::{self as sbq};
use crate::{Avance, ErrorRaid, Nivel, Operacion, Version};

/// Sectores entre un punto de reanudación guardado y el siguiente (16 MiB).
const GUARDAR_CADA: u64 = 32768;

/// Lo encontrado al igualar un tramo, en sectores.
#[derive(Default)]
struct Igualado {
    diferencias: u64,
    perdidos: u64,
}

fn distintos(a: &[u8], b: &[u8]) -> u64 {
    a.chunks(512).zip(b.chunks(512)).filter(|(x, y)| x != y).count() as u64
}

impl<D: AparatoBloques + ?Sized> Conjunto<D> {
    /// Pone los repuestos en los lugares vacíos.
    pub(crate) fn activar_repuestos(&mut self) {
        if self.solo_lectura || !self.geo.nivel.redundante() {
            return;
        }
        if self.externo.is_some() {
            self.activar_del_grupo();
            return;
        }
        for lugar in 0..self.geo.lugares {
            if self.en_lugar(lugar).is_some() {
                continue;
            }
            let dev = self.geo.dev;
            let Some(i) = self.indices(|m| m.fallido.is_none() && m.lugar.is_none() && m.datos_sectores >= dev).first().copied() else { return };
            let m = self.miembro(i);
            m.lugar = Some(lugar);
            m.hasta = Some(0);
            self.meta_pendiente = true;
            self.avisar(format!("el repuesto {} entra en el lugar {}", i, lugar));
        }
    }

    /// Pone en un lugar vacío un disco de repuesto del grupo del firmware. De uno en
    /// uno y sin nada por sincronizar: es lo que los metadatos saben decir.
    fn activar_del_grupo(&mut self) {
        let Some((grupo, v)) = self.externo.as_ref().map(|e| (e.grupo.clone(), e.v)) else { return };
        if self.pendiente.is_some() || self.miembros.iter().flatten().any(|m| m.presente() && m.hasta.is_some()) {
            return;
        }
        let Some(lugar) = (0..self.geo.lugares).find(|&l| self.en_lugar(l).is_none()) else { return };
        let g = grupo.borrow();
        let Some((disco, ap, desde)) = g.tomar_repuesto(v, self.geo.dev) else { return };
        let Some(modelo) = self.miembros.iter().flatten().find(|m| m.al_dia()) else { return };
        let mut m = miembro(ap, disco, lugar, desde, self.geo.dev, "", 0);
        m.sb = modelo.sb.clone();
        m.sb.0[sbq::BANDERAS] = 0;
        m.malos_tope = modelo.malos_tope;
        m.hasta = Some(0);
        m.super_sector = g.sector_mapa(v, disco);
        drop(g);
        if let Some(mapa) = &mut self.mapa {
            mapa.ensuciar();
        }
        let i = self.miembros.iter().position(|m| m.is_none()).unwrap_or(self.miembros.len());
        if i == self.miembros.len() {
            self.miembros.push(Some(m));
        } else {
            self.miembros[i] = Some(m);
        }
        self.meta_pendiente = true;
        self.avisar(format!("el disco de repuesto {} entra en el lugar {} como miembro {}", disco, lugar, i));
    }

    /// Suma un disco al grupo del firmware: entra donde falte uno, o queda de
    /// repuesto para todos los volúmenes del grupo. Lo que tuviera se pierde.
    pub fn agregar_disco(&mut self, disco: Disco<D>) -> Result<(), ErrorRaid> {
        if self.solo_lectura {
            return Err(ErrorRaid::SoloLectura);
        }
        let Some(grupo) = self.externo.as_ref().map(|e| e.grupo.clone()) else {
            return Err(ErrorRaid::Argumento(String::from("el conjunto no es de un firmware")));
        };
        grupo.borrow_mut().agregar(disco)?;
        self.activar_repuestos();
        self.guardar()
    }

    /// Cuánto procesar de una vez desde `en`.
    fn largo_tramo(&self, en: u64, total: u64) -> u64 {
        let franjeado = self.geo.con_paridad() || self.geo.nivel == Nivel::Raid10;
        let unidad = if franjeado { self.geo.trozo } else { TRAMO };
        TRAMO.min(unidad - en % unidad).min(total - en)
    }

    fn escribir_en(&mut self, i: usize, en: u64, datos: &[u8]) -> Result<(), ErrorRaid> {
        if let Err(causa) = self.miembro(i).escribir(en, datos) {
            if !self.fallar(i, format!("falló al escribir en el sector {}: {:?}", en, causa)) {
                return Err(ErrorRaid::Miembro { miembro: i, sector: en, operacion: "escribir", causa });
            }
        }
        Ok(())
    }

    /// Deja iguales las copias (o la paridad de la fila) del tramo. Al
    /// `comprobar`, cuenta lo distinto y solo escribe si `reparar`.
    fn igualar(&mut self, en: u64, largo: u64, comprobar: bool, reparar: bool) -> Result<Igualado, ErrorRaid> {
        let escribir = !comprobar || reparar;
        if self.geo.con_paridad() {
            self.igualar_paridad(en, largo, comprobar, escribir)
        } else {
            self.igualar_copias(en, largo, comprobar, escribir)
        }
    }

    fn igualar_copias(&mut self, en: u64, largo: u64, comprobar: bool, escribir: bool) -> Result<Igualado, ErrorRaid> {
        let copias = self.geo.tramo(en, largo).1;
        let bytes = (largo * 512) as usize;
        let mut leidas: Vec<(usize, u64, Vec<u8>)> = Vec::new();
        let mut malas = Vec::new();
        let mut atrasadas = Vec::new();
        for (lugar, en_miembro) in copias {
            let Some(i) = self.en_lugar(lugar) else { continue };
            let m = self.miembro(i);
            if m.util(en_miembro, largo) {
                let mut d = vec![0u8; bytes];
                match m.leer(en_miembro, &mut d) {
                    Ok(()) => leidas.push((i, en_miembro, d)),
                    Err(_) => malas.push((i, en_miembro)),
                }
            } else if !comprobar {
                atrasadas.push((i, en_miembro));
            }
        }
        let mut r = Igualado::default();
        let Some((_, _, buena)) = leidas.first() else {
            if !malas.is_empty() {
                r.perdidos = largo;
                self.avisar(format!("ninguna copia del sector {} se pudo leer", en));
            }
            return Ok(r);
        };
        let buena = buena.clone();
        let diferentes: Vec<(usize, u64)> = leidas
            .iter()
            .filter(|l| l.2 != buena)
            .map(|l| {
                r.diferencias = r.diferencias.max(distintos(&l.2, &buena));
                (l.0, l.1)
            })
            .collect();
        if escribir && !diferentes.is_empty() {
            if comprobar {
                self.preparar(en, en + largo)?;
            }
            for &(i, en_miembro) in &diferentes {
                self.escribir_en(i, en_miembro, &buena)?;
            }
        }
        for (i, en_miembro) in atrasadas {
            self.escribir_en(i, en_miembro, &buena)?;
        }
        for (i, en_miembro) in malas {
            self.corregir(i, en_miembro, &buena);
        }
        Ok(r)
    }

    fn igualar_paridad(&mut self, en: u64, largo: u64, comprobar: bool, escribir: bool) -> Result<Igualado, ErrorRaid> {
        let fila = self.geo.fila(en / self.geo.trozo);
        let mut r = Igualado::default();
        // Si a la fila le falta un dato, su paridad es lo único que lo tiene.
        if fila.datos.iter().any(|&l| self.util_en(l, en, largo).is_none()) {
            return Ok(r);
        }
        let quiere = vec![true; fila.datos.len()];
        let mut f = crate::conjunto::Franjas { datos: Vec::new(), p: None, q: None, malas: Vec::new() };
        let mut ilegible = false;
        for &lugar in &fila.datos {
            let mut d = vec![0u8; (largo * 512) as usize];
            let leido = self.util_en(lugar, en, largo).is_some_and(|i| self.miembro(i).leer(en, &mut d).is_ok());
            ilegible |= !leido;
            f.datos.push(d);
        }
        if ilegible {
            // Sin sincronizar la paridad no es de fiar para rearmar.
            if !comprobar {
                r.perdidos = largo;
                self.avisar(format!("un dato de la fila del sector {} no se pudo leer y su paridad aún no vale", en));
                return Ok(r);
            }
            f = self.leer_fila(&fila, en, largo, &quiere)?;
            self.corregir_fila(&fila, &f, en);
        }
        let (p, q) = calcular(&f.datos, &fila.orden, fila.q.is_some());
        let mut paridades = vec![(fila.p, p, Cual::P)];
        if let (Some(lugar), Some(q)) = (fila.q, q) {
            paridades.push((lugar, q, Cual::Q));
        }
        for (lugar, debida, _) in paridades {
            let Some(i) = self.en_lugar(lugar) else { continue };
            let m = self.miembro(i);
            let poner = if m.util(en, largo) {
                let mut actual = vec![0u8; debida.len()];
                match m.leer(en, &mut actual) {
                    Ok(()) => {
                        let d = distintos(&actual, &debida);
                        r.diferencias = r.diferencias.max(d);
                        d > 0 && escribir
                    }
                    Err(_) => true,
                }
            } else {
                !comprobar
            };
            if poner {
                if comprobar {
                    self.preparar(en, en + largo)?;
                }
                self.escribir_en(i, en, &debida)?;
            }
        }
        Ok(r)
    }

    /// Lo que le toca al miembro `i` en `[en, en + largo)`; `None` si ese
    /// sitio no guarda nada.
    fn rearmar_para(&mut self, i: usize, en: u64, largo: u64) -> Result<Option<Vec<u8>>, ErrorRaid> {
        let Some(lugar) = self.miembro(i).lugar else { return Ok(None) };
        let mut destino = vec![0u8; (largo * 512) as usize];
        if !self.geo.con_paridad() {
            let s = match self.geo.nivel {
                Nivel::Raid10 => match self.geo.inverso(lugar, en) {
                    Some(s) => s,
                    None => return Ok(None),
                },
                _ => en,
            };
            let copias = self.geo.tramo(s, largo).1;
            self.leer_copias(&copias, &mut destino, s)?;
            return Ok(Some(destino));
        }
        let fila = self.geo.fila(en / self.geo.trozo);
        if let Some(k) = fila.datos.iter().position(|&l| l == lugar) {
            let mut quiere = vec![false; fila.datos.len()];
            quiere[k] = true;
            let f = self.leer_fila(&fila, en, largo, &quiere)?;
            self.corregir_fila(&fila, &f, en);
            return Ok(Some(f.datos[k].clone()));
        }
        let f = self.leer_fila(&fila, en, largo, &vec![true; fila.datos.len()])?;
        self.corregir_fila(&fila, &f, en);
        let (p, q) = calcular(&f.datos, &fila.orden, fila.q.is_some());
        Ok(if lugar == fila.p { Some(p) } else { q })
    }

    fn avance(&self, operacion: Operacion, hecho: u64, total: u64, diferencias: u64, perdidos: u64) -> Avance {
        Avance {
            operacion,
            hecho: hecho / self.bsec,
            total: total / self.bsec,
            terminado: self.resumen().operacion == Operacion::Nada,
            diferencias: diferencias.div_ceil(self.bsec),
            perdidos: perdidos.div_ceil(self.bsec),
        }
    }

    fn punto_si_toca(&mut self, hecho: u64, terminado: bool) -> Result<(), ErrorRaid> {
        self.sin_guardar += hecho;
        if terminado || self.sin_guardar >= GUARDAR_CADA {
            self.asentar()?;
        } else if self.meta_pendiente {
            self.guardar()?;
        }
        Ok(())
    }

    fn paso_sincronizar(&mut self, max: u64) -> Result<Avance, ErrorRaid> {
        let total = self.geo.espacio_sinc();
        let mut en = self.pendiente.unwrap_or(total);
        let (mut hecho, mut perdidos) = (0, 0);
        while en < total && hecho < max {
            let mut fin_de_bit = total;
            if let Some(m) = &self.por_sincronizar {
                // Los tramos sin marca ya coinciden.
                let Some(bit) = (en / m.trozo..m.cantidad()).find(|&i| m.puesto(i)) else {
                    en = total;
                    break;
                };
                en = en.max(bit * m.trozo);
                fin_de_bit = ((bit + 1) * m.trozo).min(total);
            }
            let largo = self.largo_tramo(en, total).min(fin_de_bit - en).min(max - hecho);
            perdidos += self.igualar(en, largo, false, true)?.perdidos;
            en += largo;
            hecho += largo;
            if let Some(m) = &mut self.por_sincronizar {
                if en >= fin_de_bit {
                    m.quitar((en - 1) / m.trozo);
                }
            }
        }
        self.pendiente = (en < total).then_some(en);
        if self.pendiente.is_none() {
            self.por_sincronizar = None;
            if self.externo.is_some() {
                // Las copias ya coinciden: se puede leer de cualquiera.
                for m in self.miembros.iter_mut().flatten() {
                    m.sb.0[sbq::BANDERAS] = 0;
                }
            }
        }
        self.punto_si_toca(hecho, en >= total)?;
        Ok(self.avance(Operacion::Resincronizacion, en, total, 0, perdidos))
    }

    fn paso_reconstruir(&mut self, max: u64) -> Result<Avance, ErrorRaid> {
        let dev = self.geo.dev;
        let mut en = self.miembros.iter().flatten().filter_map(|m| m.hasta).min().unwrap_or(dev);
        let (mut hecho, mut perdidos) = (0, 0);
        while en < dev && hecho < max {
            let largo = self.largo_tramo(en, dev).min(max - hecho);
            let destinos = self.indices(|m| m.hasta.is_some_and(|h| h <= en));
            if destinos.is_empty() {
                break;
            }
            for &i in &destinos {
                match self.rearmar_para(i, en, largo) {
                    Ok(Some(datos)) => self.escribir_en(i, en, &datos)?,
                    Ok(None) => {}
                    Err(e) => {
                        // Sin de dónde sacarlo, el destino lo anota como malo:
                        // leerlo dará error en vez de datos inventados.
                        if !self.miembro(i).anotar_malo(en, largo) {
                            return Err(e);
                        }
                        perdidos += largo;
                        self.avisar(format!("el miembro {} queda con {} sectores malos desde el {}: {}", i, largo, en, e));
                    }
                }
            }
            en += largo;
            hecho += largo;
            for i in destinos {
                let m = self.miembro(i);
                if m.fallido.is_none() {
                    m.hasta = Some(en);
                }
            }
        }
        if en >= dev {
            for i in self.indices(|m| m.hasta.is_some_and(|h| h >= dev)) {
                self.miembro(i).hasta = None;
                self.meta_pendiente = true;
                self.avisar(format!("el miembro {} quedó reconstruido", i));
            }
        }
        self.punto_si_toca(hecho, en >= dev)?;
        Ok(self.avance(Operacion::Reconstruccion, en, dev, 0, perdidos))
    }

    fn paso_comprobar(&mut self, max: u64) -> Result<Avance, ErrorRaid> {
        let total = self.geo.espacio_sinc();
        let Some(Comprobacion { mut en, mut diferencias, reparar }) = self.comprobacion.take() else {
            return Ok(self.resumen());
        };
        let (mut hecho, mut perdidos) = (0, 0);
        let mut resultado = Ok(());
        while en < total && hecho < max {
            let largo = self.largo_tramo(en, total).min(max - hecho);
            match self.igualar(en, largo, true, reparar) {
                Ok(r) => {
                    diferencias += r.diferencias;
                    perdidos += r.perdidos;
                }
                Err(e) => {
                    resultado = Err(e);
                    break;
                }
            }
            en += largo;
            hecho += largo;
        }
        let terminado = en >= total;
        if !terminado {
            self.comprobacion = Some(Comprobacion { en, diferencias, reparar });
        }
        resultado?;
        self.punto_si_toca(hecho, terminado)?;
        let operacion = if reparar { Operacion::Reparacion } else { Operacion::Comprobacion };
        Ok(self.avance(operacion, en, total, diferencias, perdidos))
    }

    /// Adelanta hasta `max_bloques` del trabajo pendiente. Sin trabajo, deja
    /// el conjunto anotado limpio.
    pub fn avanzar(&mut self, max_bloques: u64) -> Result<Avance, ErrorRaid> {
        if self.solo_lectura {
            return Ok(Avance { operacion: Operacion::Nada, hecho: 0, total: 0, terminado: true, diferencias: 0, perdidos: 0 });
        }
        self.revisar_grupo();
        self.activar_repuestos();
        if self.meta_pendiente {
            self.guardar()?;
        }
        let max = max_bloques.max(1).saturating_mul(self.bsec);
        let r = if self.pendiente.is_some() {
            self.paso_sincronizar(max)
        } else if self.miembros.iter().flatten().any(|m| m.hasta.is_some()) {
            self.paso_reconstruir(max)
        } else if self.comprobacion.is_some() {
            self.paso_comprobar(max)
        } else if self.hay_que_asentar() {
            self.asentar().map(|()| self.resumen())
        } else {
            Ok(self.resumen())
        };
        if let Err(e) = &r {
            self.ultimo_error = Some(e.clone());
        }
        let mut a = r?;
        if a.terminado {
            // Un repuesto del firmware espera a que no quede otra cosa por hacer.
            self.activar_repuestos();
            a.terminado = !self.miembros.iter().flatten().any(|m| m.hasta.is_some());
        }
        Ok(a)
    }

    /// Empieza a comprobar que las copias o la paridad coinciden con los
    /// datos; con `reparar`, las rehace donde no. Avanza con `avanzar`.
    pub fn comprobar(&mut self, reparar: bool) -> Result<(), ErrorRaid> {
        if self.solo_lectura {
            return Err(ErrorRaid::SoloLectura);
        }
        if !self.geo.nivel.redundante() {
            return Err(ErrorRaid::NoSoportado(format!("{:?} no tiene redundancia que comprobar", self.geo.nivel)));
        }
        if self.pendiente.is_some() || self.miembros.iter().flatten().any(|m| m.hasta.is_some()) {
            return Err(ErrorRaid::Argumento(String::from("antes hay que terminar la sincronización o la reconstrucción pendiente")));
        }
        self.comprobacion = Some(Comprobacion { en: 0, diferencias: 0, reparar });
        self.guardar()
    }

    /// Sectores de datos que puede usar un miembro con su aparato como está.
    fn capacidad(&self, m: &Miembro<D>) -> u64 {
        let fin = match m.version {
            // El superbloque no se mueve: hasta donde empieza lo que lo precede.
            Version::V1_0 => {
                let mapa = self.mapa.as_ref().map_or(0, |x| x.desde_sb.min(0));
                m.super_sector.saturating_add_signed(i64::from(mapa.min(-8)))
            }
            _ => sbq::sectores(&*m.ap),
        };
        fin.saturating_sub(m.datos_desde) / self.bsec * self.bsec
    }

    /// Prepara un aparato como miembro nuevo (de momento, repuesto).
    fn sumar_miembro(&mut self, ap: Box<D>, necesarios: u64) -> Result<usize, ErrorRaid> {
        let indice = self.miembros.iter().position(|m| m.is_none()).unwrap_or(self.miembros.len());
        sbq::comprobar_aparato(&*ap, indice)?;
        if ap.solo_lectura() {
            return Err(ErrorRaid::Argumento(String::from("el aparato es de solo lectura")));
        }
        let bs = self.bsec as usize * 512;
        if ap.tamano_bloque() > bs {
            return Err(ErrorRaid::Argumento(format!("su bloque de {} bytes no cabe en el de {} del conjunto", ap.tamano_bloque(), bs)));
        }
        let Some(modelo) = self.miembros.iter().flatten().find(|m| m.al_dia()) else {
            return Err(ErrorRaid::Argumento(String::from("no queda un miembro al día del que copiar la disposición")));
        };
        let (version, datos_desde, mut sb) = (modelo.version, modelo.datos_desde, modelo.sb.clone());
        let total = sbq::sectores(&*ap);
        let super_sector = sbq::lugar(version, total).ok_or_else(|| ErrorRaid::Argumento(format!("con {} sectores no cabe el superbloque", total)))?;
        let numero = self.miembros.iter().flatten().map(|m| m.numero + 1).max().unwrap_or(0);
        if numero >= sbq::MAX_NUMEROS {
            return Err(ErrorRaid::Argumento(String::from("el formato no admite más miembros")));
        }
        let malos_desde = sb.u32(sbq::MALOS_DESDE) as i32;
        let con_malos = match version {
            Version::V1_0 => malos_desde == -8,
            _ => malos_desde > 0 && super_sector + malos_desde as u64 + 8 <= datos_desde,
        };
        sb.poner64(sbq::SUPER_SECTOR, super_sector);
        sb.poner32(sbq::NUMERO, numero);
        sb.poner32(sbq::CORREGIDAS, 0);
        sb.0[sbq::BANDERAS] = 0;
        sb.0[sbq::MALOS_CORRIMIENTO] = 0;
        sb.poner16(sbq::MALOS_SECTORES, if con_malos { 8 } else { 0 });
        sb.poner32(sbq::MALOS_DESDE, if con_malos { malos_desde as u32 } else { 0 });
        sb.0[sbq::UUID_MIEMBRO..sbq::UUID_MIEMBRO + 16].copy_from_slice(&uuid_nuevo()?);
        let mut m = Miembro {
            ap,
            sb,
            version,
            numero,
            lugar: None,
            hasta: None,
            fallido: None,
            super_sector,
            datos_desde,
            datos_sectores: 0,
            malos: Vec::new(),
            malos_tope: 0,
            malos_sucios: con_malos,
            corregidas: 0,
        };
        m.datos_sectores = self.capacidad(&m);
        if m.datos_sectores < necesarios {
            return Err(ErrorRaid::Argumento(format!("le caben {} sectores de datos y hacen falta {}", m.datos_sectores, necesarios)));
        }
        borrar_viejos(&mut *m.ap, super_sector, indice)?;
        if let Some(mapa) = &mut self.mapa {
            mapa.ensuciar();
        }
        if indice == self.miembros.len() {
            self.miembros.push(Some(m));
        } else {
            self.miembros[indice] = Some(m);
        }
        Ok(indice)
    }

    /// Suma un aparato: entra donde falte uno (y se reconstruye con
    /// `avanzar`) o queda de repuesto. Devuelve su índice.
    pub fn agregar(&mut self, ap: Box<D>) -> Result<usize, ErrorRaid> {
        if self.solo_lectura {
            return Err(ErrorRaid::SoloLectura);
        }
        if self.externo.is_some() {
            return Err(ErrorRaid::Argumento(String::from("a un volumen del firmware se le suma un disco entero, con `agregar_disco`")));
        }
        if !self.geo.nivel.redundante() {
            return Err(ErrorRaid::Argumento(format!("{:?} no admite repuestos; el lineal se agranda con `crecer`", self.geo.nivel)));
        }
        let i = self.sumar_miembro(ap, self.geo.dev)?;
        self.activar_repuestos();
        self.guardar()?;
        Ok(i)
    }

    /// Agranda el conjunto: suma `nuevos` (espejos en RAID1, miembros al
    /// final en lineal) y usa el espacio que hayan ganado los que están.
    pub fn crecer(&mut self, nuevos: Vec<Box<D>>) -> Result<(), ErrorRaid> {
        if self.solo_lectura {
            return Err(ErrorRaid::SoloLectura);
        }
        if self.externo.is_some() {
            return Err(ErrorRaid::NoSoportado(String::from("cambiar un volumen que hizo el firmware")));
        }
        let nivel = self.geo.nivel;
        if self.pendiente.is_some() || self.comprobacion.is_some() || self.degradado() {
            return Err(ErrorRaid::Argumento(String::from("solo se agranda un conjunto completo y sin trabajo pendiente")));
        }
        match nivel {
            Nivel::Raid0 => return Err(ErrorRaid::NoSoportado(String::from("RAID0 no crece sin remodelar sus franjas"))),
            Nivel::Lineal if nuevos.is_empty() => return Err(ErrorRaid::Argumento(String::from("un lineal crece con miembros nuevos"))),
            Nivel::Raid4 | Nivel::Raid5 | Nivel::Raid6 | Nivel::Raid10 if !nuevos.is_empty() => {
                return Err(ErrorRaid::NoSoportado(format!("sumar lugares a {:?} es remodelarlo", nivel)));
            }
            _ => {}
        }
        let necesarios = if nivel == Nivel::Lineal { self.geo.trozo.max(self.bsec) } else { self.geo.dev };
        let mut entran = Vec::new();
        for ap in nuevos {
            match self.sumar_miembro(ap, necesarios) {
                Ok(i) => entran.push(i),
                Err(e) => {
                    for i in entran {
                        self.miembros[i] = None;
                    }
                    return Err(e);
                }
            }
        }
        let lugares = self.geo.lugares + entran.len() as u32;
        let capacidades: Vec<(usize, u64)> =
            self.miembros.iter().enumerate().filter_map(|(i, m)| m.as_ref().filter(|m| m.presente() || entran.contains(&i)).map(|m| (i, self.capacidad(m)))).collect();
        let mut areas = vec![0u64; lugares as usize];
        for l in 0..self.geo.lugares {
            if let Some(i) = self.en_lugar(l) {
                // Lo que ya está en un lineal no se mueve.
                areas[l as usize] = self.miembro(i).datos_sectores;
            }
        }
        for (k, &i) in entran.iter().enumerate() {
            areas[self.geo.lugares as usize + k] = self.miembro(i).datos_sectores;
        }
        let tamano = if nivel.redundante() {
            let paso = self.geo.trozo.max(8).max(self.bsec);
            (capacidades.iter().map(|c| c.1).min().unwrap_or(0) / paso * paso).max(self.tamano)
        } else {
            0
        };
        let geo = Geometria::nueva(nivel, self.geo.disposicion, self.geo.trozo, lugares, tamano, &areas).map_err(ErrorRaid::Argumento);
        let geo = geo.and_then(|g| {
            let lejanas = nivel == Nivel::Raid10 && (self.geo.disposicion >> 8) & 0xff > 1 && self.geo.disposicion & 0x1_0000 == 0;
            if entran.is_empty() && g.dev <= self.geo.dev {
                Err(ErrorRaid::Argumento(String::from("los miembros no tienen espacio nuevo")))
            } else if lejanas && g.dev > self.geo.dev {
                Err(ErrorRaid::NoSoportado(String::from("un RAID10 con copias lejanas no crece: cambiaría dónde está cada copia")))
            } else {
                Ok(g)
            }
        });
        let geo = match geo {
            Ok(g) => g,
            Err(e) => {
                for i in entran {
                    self.miembros[i] = None;
                }
                return Err(e);
            }
        };
        let antes = self.geo.espacio_sinc();
        let primero_nuevo = self.geo.lugares;
        self.geo = geo;
        self.tamano = tamano;
        for (i, capacidad) in capacidades {
            if nivel.redundante() {
                self.miembro(i).datos_sectores = capacidad;
            }
        }
        for (k, i) in entran.into_iter().enumerate() {
            let m = self.miembro(i);
            m.lugar = Some(primero_nuevo + k as u32);
            // Un espejo nuevo está vacío; un miembro de lineal, no le debe nada.
            m.hasta = (nivel == Nivel::Raid1).then_some(0);
        }
        let ahora = self.geo.espacio_sinc();
        if ahora > antes {
            // Lo que se sumó puede diferir entre copias.
            if let Some(mapa) = &mut self.mapa {
                mapa.redimensionar(ahora);
                let mut falta = mapa.clone();
                falta.dejar(None);
                falta.marcar(antes, ahora);
                mapa.marcar(antes, ahora);
                self.por_sincronizar = Some(falta);
            }
            self.pendiente = Some(antes);
        }
        self.guardar()
    }
}
