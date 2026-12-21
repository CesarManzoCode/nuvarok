//! Listas de ejecuciones (data runs): cómo un atributo no residente dice qué
//! clústeres del volumen guardan sus datos. Cada ejecución es un largo en
//! clústeres y un desplazamiento con signo respecto del LCN de la anterior; sin
//! desplazamiento es un hueco (clústeres sin asignar, que leen ceros).

use alloc::vec::Vec;

/// Una ejecución: `largo` clústeres a partir del clúster virtual `vcn`, que
/// están en el clúster lógico `lcn` o, si es `None`, son un hueco.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ejecucion {
    pub vcn: u64,
    pub lcn: Option<u64>,
    pub largo: u64,
}

impl Ejecucion {
    pub fn fin_vcn(&self) -> u64 {
        self.vcn.saturating_add(self.largo)
    }
}

/// Decodifica los pares de mapeo de `datos` (hasta el byte 0 o el final) con la
/// primera ejecución en `vcn_inicial`.
pub fn decodificar(datos: &[u8], vcn_inicial: u64) -> Result<Vec<Ejecucion>, &'static str> {
    let mut runs = Vec::new();
    let mut i = 0usize;
    let mut vcn = vcn_inicial;
    let mut lcn_ant: i64 = 0;
    while i < datos.len() {
        let cab = datos[i];
        if cab == 0 {
            break;
        }
        i += 1;
        let nl = (cab & 0x0F) as usize;
        let no = (cab >> 4) as usize;
        if nl == 0 || nl > 8 || no > 8 {
            return Err("lista de ejecuciones: tamaños de campo inválidos");
        }
        if i + nl + no > datos.len() {
            return Err("lista de ejecuciones: cortada a la mitad de un par");
        }
        let mut largo = 0u64;
        for k in 0..nl {
            largo |= (datos[i + k] as u64) << (8 * k);
        }
        i += nl;
        if largo == 0 || largo >= 1 << 56 {
            return Err("lista de ejecuciones: largo en clústeres inválido");
        }
        if no == 0 {
            runs.push(Ejecucion { vcn, lcn: None, largo });
        } else {
            let mut d: i64 = 0;
            for k in 0..no {
                d |= (datos[i + k] as i64) << (8 * k);
            }
            if no < 8 && datos[i + no - 1] & 0x80 != 0 {
                d |= (-1i64) << (8 * no);
            }
            i += no;
            lcn_ant = lcn_ant.checked_add(d).ok_or("lista de ejecuciones: el LCN se desborda")?;
            if lcn_ant < 0 {
                return Err("lista de ejecuciones: LCN negativo");
            }
            runs.push(Ejecucion { vcn, lcn: Some(lcn_ant as u64), largo });
        }
        vcn = vcn.checked_add(largo).ok_or("lista de ejecuciones: el VCN se desborda")?;
    }
    Ok(runs)
}

pub(crate) fn bytes_sin_signo(v: u64) -> usize {
    let mut n = 1;
    while n < 8 && v >= 1u64 << (8 * n - 1) {
        n += 1;
    }
    n
}

pub(crate) fn bytes_con_signo(d: i64) -> usize {
    let mut n = 1;
    while n < 8 {
        let lim = 1i64 << (8 * n - 1);
        if d >= -lim && d < lim {
            break;
        }
        n += 1;
    }
    n
}

/// Agrega a `salida` los pares de mapeo de `runs` (el LCN de la primera es
/// absoluto) y el byte 0 que los termina.
pub fn codificar(runs: &[Ejecucion], salida: &mut Vec<u8>) {
    let mut ant: i64 = 0;
    for r in runs {
        let nl = bytes_sin_signo(r.largo);
        match r.lcn {
            None => {
                salida.push(nl as u8);
                salida.extend_from_slice(&r.largo.to_le_bytes()[..nl]);
            }
            Some(l) => {
                let d = (l as i64).wrapping_sub(ant);
                ant = l as i64;
                let no = bytes_con_signo(d);
                salida.push(((no << 4) | nl) as u8);
                salida.extend_from_slice(&r.largo.to_le_bytes()[..nl]);
                salida.extend_from_slice(&d.to_le_bytes()[..no]);
            }
        }
    }
    salida.push(0);
}

/// Cuántos bytes ocupan los pares de mapeo de `runs`, con su byte final.
pub fn tam_codificado(runs: &[Ejecucion]) -> usize {
    let mut v = Vec::new();
    codificar(runs, &mut v);
    v.len()
}

/// Total de clústeres que cubren las ejecuciones (huecos incluidos).
pub fn clusteres(runs: &[Ejecucion]) -> u64 {
    runs.iter().map(|r| r.largo).sum()
}

/// Total de clústeres realmente asignados (sin huecos).
pub fn clusteres_asignados(runs: &[Ejecucion]) -> u64 {
    runs.iter().filter(|r| r.lcn.is_some()).map(|r| r.largo).sum()
}

/// Índice de la ejecución que contiene `vcn`.
pub fn localizar(runs: &[Ejecucion], vcn: u64) -> Option<usize> {
    let i = runs.partition_point(|r| r.fin_vcn() <= vcn);
    if i < runs.len() && runs[i].vcn <= vcn { Some(i) } else { None }
}

/// Vuelve a numerar los VCN desde `inicio` y junta ejecuciones vecinas que se
/// pueden fundir (dos huecos, o dos tramos contiguos en el volumen).
pub fn normalizar(runs: &mut Vec<Ejecucion>, inicio: u64) {
    let mut salida: Vec<Ejecucion> = Vec::with_capacity(runs.len());
    let mut vcn = inicio;
    for r in runs.iter() {
        if r.largo == 0 {
            continue;
        }
        if let Some(u) = salida.last_mut() {
            let junta = match (u.lcn, r.lcn) {
                (None, None) => true,
                (Some(a), Some(b)) => a.checked_add(u.largo) == Some(b),
                _ => false,
            };
            if junta {
                u.largo += r.largo;
                vcn += r.largo;
                continue;
            }
        }
        salida.push(Ejecucion { vcn, lcn: r.lcn, largo: r.largo });
        vcn += r.largo;
    }
    *runs = salida;
}

/// Agrega al final `largo` clústeres (en `lcn`, o un hueco).
pub fn agregar(runs: &mut Vec<Ejecucion>, lcn: Option<u64>, largo: u64) {
    if largo == 0 {
        return;
    }
    let vcn = runs.last().map(|r| r.fin_vcn()).unwrap_or(0);
    runs.push(Ejecucion { vcn, lcn, largo });
    let inicio = runs[0].vcn;
    normalizar(runs, inicio);
}

/// Corta las ejecuciones para que cubran solo hasta `vcn_fin` (exclusive) y
/// devuelve los tramos reales (lcn, largo) que dejaron de usarse.
pub fn recortar(runs: &mut Vec<Ejecucion>, vcn_fin: u64) -> Vec<(u64, u64)> {
    let mut liberados = Vec::new();
    let mut nuevas = Vec::with_capacity(runs.len());
    for r in runs.iter() {
        if r.vcn >= vcn_fin {
            if let Some(l) = r.lcn {
                liberados.push((l, r.largo));
            }
        } else if r.fin_vcn() > vcn_fin {
            let queda = vcn_fin - r.vcn;
            nuevas.push(Ejecucion { vcn: r.vcn, lcn: r.lcn, largo: queda });
            if let Some(l) = r.lcn {
                liberados.push((l + queda, r.largo - queda));
            }
        } else {
            nuevas.push(*r);
        }
    }
    *runs = nuevas;
    liberados
}

/// Reemplaza el rango `[vcn, vcn + largo)` (que debe estar dentro de lo que
/// cubren las ejecuciones) por un solo tramo en `lcn` (o un hueco). Devuelve
/// los tramos reales que dejaron de usarse.
pub fn poner_rango(runs: &mut Vec<Ejecucion>, vcn: u64, largo: u64, lcn: Option<u64>) -> Vec<(u64, u64)> {
    let fin = vcn + largo;
    let mut liberados = Vec::new();
    let mut nuevas: Vec<Ejecucion> = Vec::with_capacity(runs.len() + 2);
    let mut puesto = false;
    for r in runs.iter() {
        let r_fin = r.fin_vcn();
        if r_fin <= vcn || r.vcn >= fin {
            if r.vcn >= fin && !puesto {
                nuevas.push(Ejecucion { vcn, lcn, largo });
                puesto = true;
            }
            nuevas.push(*r);
            continue;
        }
        if r.vcn < vcn {
            nuevas.push(Ejecucion { vcn: r.vcn, lcn: r.lcn, largo: vcn - r.vcn });
        }
        if !puesto {
            nuevas.push(Ejecucion { vcn, lcn, largo });
            puesto = true;
        }
        let sol_ini = r.vcn.max(vcn);
        let sol_fin = r_fin.min(fin);
        if let Some(l) = r.lcn {
            liberados.push((l + (sol_ini - r.vcn), sol_fin - sol_ini));
        }
        if r_fin > fin {
            nuevas.push(Ejecucion { vcn: fin, lcn: r.lcn.map(|l| l + (fin - r.vcn)), largo: r_fin - fin });
        }
    }
    if !puesto {
        nuevas.push(Ejecucion { vcn, lcn, largo });
    }
    let inicio = nuevas.first().map(|r| r.vcn).unwrap_or(0);
    normalizar(&mut nuevas, inicio);
    *runs = nuevas;
    liberados
}

/// Cuántas ejecuciones de `runs` (contando desde la primera, con el LCN de la
/// primera absoluto) caben en `max` bytes de pares de mapeo, contando el byte
/// final.
pub fn cuantas_caben(runs: &[Ejecucion], max: usize) -> usize {
    let mut prev: i64 = 0;
    let mut bytes = 1usize;
    for (k, r) in runs.iter().enumerate() {
        let nl = bytes_sin_signo(r.largo);
        let tam = match r.lcn {
            None => 1 + nl,
            Some(l) => 1 + nl + bytes_con_signo((l as i64).wrapping_sub(prev)),
        };
        if bytes + tam > max {
            return k;
        }
        bytes += tam;
        if let Some(l) = r.lcn {
            prev = l as i64;
        }
    }
    runs.len()
}
