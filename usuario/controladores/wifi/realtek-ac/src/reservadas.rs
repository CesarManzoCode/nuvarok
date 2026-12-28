//! Lo que el firmware manda solo desde las páginas reservadas del búfer: las
//! tramas de ahorro de una estación (PS-Poll y nulas) y la baliza de un punto
//! de acceso con su TIM.

use alloc::vec::Vec;

use controlador::fallo::{Causa, Fallo};
use controlador::familias::wifi::{Baliza, Mac};

use crate::descriptor::{self, InfoTx, QSEL_GESTION};
use crate::equipo::Equipo;
use crate::ordenes;

/// Sube las plantillas de una estación asociada a `bssid` y le dice al firmware
/// dónde quedaron.
pub fn de_estacion(e: &mut Equipo, propia: Mac, bssid: Mac, aid: u16, g5: bool) -> Result<(), Fallo> {
    let pagina = e.par.pagina as usize;
    let desc = e.par.desc_tx;
    let margen = pagina - desc;
    let base = InfoTx {
        qsel: QSEL_GESTION,
        rate_id: if g5 { 7 } else { 8 },
        rate: if g5 { 4 } else { 0 },
        tasa_fija: true,
        sin_bajar_tasa: true,
        ..InfoTx::default()
    };

    let mut sondeo = Vec::with_capacity(16);
    sondeo.extend_from_slice(&[0xa4, 0x00]);
    sondeo.extend_from_slice(&(aid | 0xc000).to_le_bytes());
    sondeo.extend_from_slice(&bssid);
    sondeo.extend_from_slice(&propia);

    let nula = |control: [u8; 2], con_qos: bool| {
        let mut t = Vec::with_capacity(26);
        t.extend_from_slice(&control);
        t.extend_from_slice(&[0, 0]);
        t.extend_from_slice(&bssid);
        t.extend_from_slice(&propia);
        t.extend_from_slice(&bssid);
        t.extend_from_slice(&[0, 0]);
        if con_qos {
            t.extend_from_slice(&[0, 0]);
        }
        t
    };
    let numerada = InfoTx { sin_secuencia_por_cola: true, numera_chip: true, ..base };
    let suma = e.palabras_suma();
    let paquetes = [
        descriptor::armar(&InfoTx { cabecera_usa_nav: true, ..base }, &sondeo, desc, suma),
        descriptor::armar(&numerada, &nula([0x48, 0x01], false), desc, suma),
        descriptor::armar(&InfoTx { para_bt: true, ..numerada }, &nula([0xc8, 0x01], true), desc, suma),
    ];
    // La primera página es la de la baliza, que una estación no tiene: un byte.
    let mut bloque = alloc::vec![0u8; margen];
    let mut lugares = [0u8; 3];
    let mut siguiente = 1usize;
    for (i, p) in paquetes.into_iter().enumerate() {
        let desde = margen + pagina * (siguiente - 1);
        bloque.resize(desde, 0);
        bloque.extend_from_slice(&p);
        lugares[i] = siguiente as u8;
        siguiente += p.len().div_ceil(pagina);
    }
    if siguiente > usize::from(e.par.paginas_reservadas) {
        return Err(Fallo::nuevo(Causa::Lleno, "las plantillas no caben en las páginas reservadas"));
    }
    let limite = e.memoria.limite;
    e.escribir_reservada(limite, &bloque, 0)?;
    ordenes::paginas_reservadas(e, lugares[0], lugares[1], lugares[2])
}

/// La trama de baliza entera con su TIM y dónde quedó este.
pub fn baliza_completa(b: &Baliza, pendientes: &[u16]) -> (Vec<u8>, usize) {
    // Mapa virtual parcial: un bit por AID; el 0 marca tráfico de grupo y va en
    // el control.
    let grupo = pendientes.contains(&0);
    let aids = pendientes.iter().copied().filter(|&a| a != 0 && a < 2008);
    let menor = aids.clone().min().map_or(0, |a| usize::from(a / 8) & !1);
    let mayor = aids.clone().max().map_or(0, |a| usize::from(a / 8));
    let mut mapa = alloc::vec![0u8; mayor.saturating_sub(menor) + 1];
    for a in aids {
        if let Some(octeto) = mapa.get_mut(usize::from(a / 8) - menor) {
            *octeto |= 1 << (a % 8);
        }
    }
    let mut t = b.cabeza.clone();
    let donde = t.len();
    t.extend_from_slice(&[5, (mapa.len() + 3) as u8, 0, b.dtim.max(1), (menor as u8) | u8::from(grupo)]);
    t.extend_from_slice(&mapa);
    t.extend_from_slice(&b.cola);
    (t, donde)
}

/// Sube (o rehace) la baliza; el chip la emite en cada TBTT.
pub fn de_punto(e: &mut Equipo, b: &Baliza, pendientes: &[u16], g5: bool) -> Result<(), Fallo> {
    let (trama, tim) = baliza_completa(b, pendientes);
    let limite = e.memoria.limite;
    let paginas = (trama.len() + e.par.desc_tx).div_ceil(e.par.pagina as usize);
    if trama.len() < 36 || paginas > usize::from(e.par.paginas_reservadas) {
        return Err(Fallo::nuevo(Causa::Argumento, "la baliza no tiene una medida válida"));
    }
    let info = InfoTx {
        de_grupo: true,
        rate_id: if g5 { 7 } else { 8 },
        rate: if g5 { 4 } else { 0 },
        tasa_fija: true,
        sin_bajar_tasa: true,
        // Contado desde el cuerpo, tras la cabecera de 24 bytes.
        tim: tim.saturating_sub(24) as u32,
        ..InfoTx::default()
    };
    e.escribir_reservada_con(limite, &trama, info)
}
