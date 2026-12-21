//! Guardar un archivo: arma su registro base y, si los atributos no caben, los
//! reparte en registros de extensión con una `$ATTRIBUTE_LIST` en el base.

use alloc::vec;
use alloc::vec::Vec;

use comun::archivos::ErrorArchivos;
use comun::bloques::AparatoBloques;

use crate::bytes::*;
use crate::ejecuciones;
use crate::fichero::*;
use crate::formato::*;
use crate::registro::*;
use crate::texto;
use crate::volumen::{R, Volumen};

/// Un trozo de atributo ya serializado y el registro que lo lleva.
struct Trozo {
    idx: usize,
    vcn_ini: u64,
    bytes: Vec<u8>,
    ranura: usize,
}

impl<B: AparatoBloques> Volumen<B> {
    /// Escribe el archivo en la MFT.
    pub(crate) fn guardar(&mut self, f: &mut Fichero) -> R<()> {
        self.exigir_escritura()?;
        let tam = self.g.tam_registro as usize;
        let cl = self.g.bytes_cluster as u64;
        for a in f.atributos.iter_mut() {
            if a.banderas & (ATR_COMPRIMIDO | ATR_DISPERSO) != 0 {
                if let Datos::No(n) = &mut a.datos {
                    n.comprimido = ejecuciones::clusteres_asignados(&n.runs) * cl;
                    if n.unidad == 0 {
                        n.unidad = 4;
                    }
                }
            }
        }
        let mayus = &self.mayus;
        f.atributos.sort_by(|a, b| a.tipo.cmp(&b.tipo).then_with(|| texto::comparar_sin_mayusculas(mayus, &a.nombre, &b.nombre)));
        let (_, cap) = espacio_atributos(tam);
        let enteros: Vec<Vec<u8>> = f.atributos.iter().map(serializar_entero).collect();
        let total: usize = enteros.iter().map(|b| b.len()).sum();
        let cab = Cabecera {
            lsn: f.lsn,
            secuencia: f.secuencia,
            enlaces: f.cantidad_nombres() as u16,
            banderas: f.banderas,
            siguiente_id: f.siguiente_id,
            ..Cabecera::default()
        };
        if total <= cap {
            let reg = armar_registro(tam, f.numero, &cab, &enteros).ok_or(ErrorArchivos::NoSoportado)?;
            self.escribir_registro_crudo(f.numero, &reg)?;
            if let Some(n) = f.lista_no_res.take() {
                for r in &n.runs {
                    if let Some(l) = r.lcn {
                        self.liberar_clusteres(l, r.largo)?;
                    }
                }
            }
            f.lista_id = None;
            for (n, _) in core::mem::take(&mut f.extension) {
                self.liberar_registro(n)?;
            }
            return Ok(());
        }
        self.guardar_con_lista(f, &cab)
    }

    fn guardar_con_lista(&mut self, f: &mut Fichero, cab: &Cabecera) -> R<()> {
        let tam = self.g.tam_registro as usize;
        let cl = self.g.bytes_cluster as u64;
        let (_, cap) = espacio_atributos(tam);
        // Cuánto se reserva en el base para la lista: al principio, una entrada
        // por atributo.
        let mut reserva = {
            let largo: usize = f.atributos.iter().map(|a| alinear8(0x1A + 2 * a.nombre.len())).sum();
            tam_residente(&lista_vacia(0), largo + 64).min(cap / 2).max(0x60)
        };
        let mut trozos: Vec<Trozo>;
        let mut ranuras: usize;
        let mut vueltas = 0;
        let (lista_bytes, lista_residente) = loop {
            let (t, r) = colocar(f, cap, reserva)?;
            trozos = t;
            ranuras = r;
            let entradas = entradas_de(f, &trozos, &[]);
            let bytes = armar_lista(&entradas);
            let limite_res = cap.saturating_sub(f.info().map(|v| tam_residente(&lista_vacia(0), v.len()) + 0x20).unwrap_or(0x68)) / 2;
            let residente = tam_residente(&lista_vacia(0), bytes.len()) <= limite_res.max(0x60);
            let necesita = if residente { tam_residente(&lista_vacia(0), bytes.len()) } else { 0x60 };
            if necesita <= reserva {
                break (bytes, residente);
            }
            reserva = necesita;
            vueltas += 1;
            if vueltas > 8 {
                return Err(ErrorArchivos::NoSoportado);
            }
        };
        // Registros de extensión: los que ya tenía y los que falten.
        let mut ext: Vec<(u64, u16)> = f.extension.clone();
        while ext.len() < ranuras - 1 {
            let n = self.asignar_registro()?;
            ext.push(n);
        }
        let sobran: Vec<(u64, u16)> = ext.split_off(ranuras - 1);
        let numero_de_ranura = |s: usize| -> (u64, u16) { if s == 0 { (f.numero, f.secuencia) } else { ext[s - 1] } };
        // La lista con los registros ya elegidos.
        let mapa: Vec<(u64, u16)> = (0..ranuras).map(numero_de_ranura).collect();
        let entradas = entradas_de(f, &trozos, &mapa);
        let bytes_lista = armar_lista(&entradas);
        debug_assert_eq!(bytes_lista.len(), lista_bytes.len());
        let id_lista = match f.lista_id {
            Some(i) => i,
            None => {
                let i = f.nuevo_id();
                f.lista_id = Some(i);
                i
            }
        };
        let mut atr_lista = Atributo { tipo: TIPO_LISTA, nombre: Vec::new(), banderas: 0, id: id_lista, indexado: 0, datos: Datos::Res(Vec::new()) };
        let pieza_lista: Vec<u8>;
        if lista_residente {
            if let Some(n) = f.lista_no_res.take() {
                for r in &n.runs {
                    if let Some(l) = r.lcn {
                        self.liberar_clusteres(l, r.largo)?;
                    }
                }
            }
            pieza_lista = serializar_residente(&atr_lista, &bytes_lista);
        } else {
            let largo = bytes_lista.len() as u64;
            let necesarios = (largo + cl - 1) / cl;
            let mut nr = match f.lista_no_res.take() {
                Some(n) if n.asignado / cl >= necesarios => n,
                otro => {
                    if let Some(n) = otro {
                        for r in &n.runs {
                            if let Some(l) = r.lcn {
                                self.liberar_clusteres(l, r.largo)?;
                            }
                        }
                    }
                    let tramos = self.asignar_clusteres(necesarios, None)?;
                    let mut runs = Vec::new();
                    for &(l, c) in &tramos {
                        ejecuciones::agregar(&mut runs, Some(l), c);
                    }
                    NoRes { runs, asignado: necesarios * cl, ..NoRes::default() }
                }
            };
            self.dev.escribir_runs(&nr.runs, cl, 0, &bytes_lista)?;
            nr.real = largo;
            nr.inicializado = largo;
            atr_lista.datos = Datos::No(nr.clone());
            pieza_lista = serializar_no_residente(&atr_lista, &nr, &nr.runs, 0, true);
            f.lista_no_res = Some(nr);
            if pieza_lista.len() > reserva {
                return Err(ErrorArchivos::NoSoportado);
            }
        }
        // Armar y escribir los registros: primero los de extensión.
        let base_ref = referencia(f.numero, f.secuencia);
        for s in 1..ranuras {
            let (n, sec) = ext[s - 1];
            let piezas: Vec<Vec<u8>> = trozos.iter().filter(|t| t.ranura == s).map(|t| t.bytes.clone()).collect();
            let ecab = Cabecera { secuencia: sec, banderas: REG_EN_USO, base: base_ref, siguiente_id: f.siguiente_id, ..Cabecera::default() };
            let reg = armar_registro(tam, n, &ecab, &piezas).ok_or(ErrorArchivos::NoSoportado)?;
            self.escribir_registro_crudo(n, &reg)?;
        }
        let mut piezas0: Vec<Vec<u8>> = Vec::new();
        let mut puesta = false;
        for t in trozos.iter().filter(|t| t.ranura == 0) {
            if !puesta && f.atributos[t.idx].tipo > TIPO_LISTA {
                piezas0.push(pieza_lista.clone());
                puesta = true;
            }
            piezas0.push(t.bytes.clone());
        }
        if !puesta {
            piezas0.push(pieza_lista.clone());
        }
        let reg = armar_registro(tam, f.numero, cab, &piezas0).ok_or(ErrorArchivos::NoSoportado)?;
        self.escribir_registro_crudo(f.numero, &reg)?;
        f.extension = ext;
        for (n, _) in sobran {
            self.liberar_registro(n)?;
        }
        Ok(())
    }
}

fn lista_vacia(id: u16) -> Atributo {
    Atributo { tipo: TIPO_LISTA, nombre: Vec::new(), banderas: 0, id, indexado: 0, datos: Datos::Res(Vec::new()) }
}

fn serializar_entero(a: &Atributo) -> Vec<u8> {
    match &a.datos {
        Datos::Res(v) => serializar_residente(a, v),
        Datos::No(n) => serializar_no_residente(a, n, &n.runs, n.runs.first().map(|r| r.vcn).unwrap_or(0), true),
    }
}

/// Las entradas de la lista para los trozos dados; `mapa` dice qué registro
/// (número, secuencia) lleva cada ranura (vacío mientras solo se mide).
fn entradas_de(f: &Fichero, trozos: &[Trozo], mapa: &[(u64, u16)]) -> Vec<EntradaLista> {
    trozos
        .iter()
        .map(|t| {
            let a = &f.atributos[t.idx];
            let (n, s) = mapa.get(t.ranura).copied().unwrap_or((0, 0));
            EntradaLista { tipo: a.tipo, nombre: a.nombre.clone(), vcn_ini: t.vcn_ini, registro: referencia(n, s), id: a.id }
        })
        .collect()
}

/// Reparte los atributos en ranuras (la 0 es el registro base) con `reserva`
/// bytes del base apartados para la lista. Devuelve los trozos y cuántas ranuras.
fn colocar(f: &Fichero, cap: usize, reserva: usize) -> R<(Vec<Trozo>, usize)> {
    let mut usado: Vec<usize> = vec![reserva];
    let mut trozos: Vec<Trozo> = Vec::new();
    let mut cur = 0usize;
    for (idx, a) in f.atributos.iter().enumerate() {
        match &a.datos {
            Datos::Res(v) => {
                let b = serializar_residente(a, v);
                if a.tipo != TIPO_INFO_ESTANDAR && usado[cur] + b.len() > cap {
                    cur += 1;
                    if cur == usado.len() {
                        usado.push(0);
                    }
                }
                if usado[cur] + b.len() > cap {
                    return Err(ErrorArchivos::NoSoportado);
                }
                usado[cur] += b.len();
                trozos.push(Trozo { idx, vcn_ini: 0, bytes: b, ranura: cur });
            }
            Datos::No(n) => {
                let h = cabecera_no_residente(a);
                let roff = alinear8(h + 2 * a.nombre.len());
                let mut inicio = 0usize;
                let mut vcn = n.runs.first().map(|r| r.vcn).unwrap_or(0);
                let mut primera = true;
                loop {
                    let resto = &n.runs[inicio..];
                    let libre = cap - usado[cur];
                    let disponible = (libre / 8 * 8).saturating_sub(roff);
                    let k = ejecuciones::cuantas_caben(resto, disponible);
                    if k == resto.len() && (disponible >= 1) {
                        let b = serializar_no_residente(a, n, resto, vcn, primera);
                        usado[cur] += b.len();
                        trozos.push(Trozo { idx, vcn_ini: vcn, bytes: b, ranura: cur });
                        break;
                    }
                    if k == 0 {
                        // Ni una ejecución cabe aquí: si la ranura ya estaba vacía, no hay remedio.
                        if usado[cur] == 0 {
                            return Err(ErrorArchivos::NoSoportado);
                        }
                        cur += 1;
                        if cur == usado.len() {
                            usado.push(0);
                        }
                        continue;
                    }
                    let b = serializar_no_residente(a, n, &resto[..k], vcn, primera);
                    usado[cur] += b.len();
                    trozos.push(Trozo { idx, vcn_ini: vcn, bytes: b, ranura: cur });
                    vcn += ejecuciones::clusteres(&resto[..k]);
                    inicio += k;
                    primera = false;
                    cur += 1;
                    if cur == usado.len() {
                        usado.push(0);
                    }
                }
            }
        }
    }
    let ranuras = trozos.iter().map(|t| t.ranura).max().unwrap_or(0) + 1;
    Ok((trozos, ranuras))
}
