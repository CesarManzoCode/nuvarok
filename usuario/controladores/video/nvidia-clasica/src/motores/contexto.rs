//! El contexto gráfico: el estado inicial que todo canal de gráficos o cómputo
//! carga la primera vez, la memoria que esos canales comparten y la lista de
//! registros que cada uno trae aparte. Orden y valores: I-128.

use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use controlador::pci::mmio::Registros;
use controlador::{Fallo, espera};

use crate::chip::Familia;
use crate::mem::{self, Vram};
use crate::motores::gr::{self, GPC_MAX, Graficos, Programas};
use crate::motores::mmu::{self, Espacio, Permisos};
use crate::motores::nvfw::Escritura;
use crate::motores::tablas;

/// Dónde ve cada canal lo que es del módulo, siempre por debajo de lo que se
/// reparte a los programas.
const VA_PAGINAS: u64 = 0x0020_0000;
const VA_ORDENES: u64 = 0x0028_0000;
const VA_LISTA: u64 = 0x0030_0000;
const VA_CONTEXTO: u64 = 0x0040_0000;
const VA_ATRIBUTOS: u64 = 0x0200_0000;

const ORDENES: u64 = 0x3000;
/// Lo que se deja delante de la imagen mientras se genera.
const DELANTE: u64 = 0x8_0000;
const PLAZO_US: u64 = 2_000_000;

/// Memoria que usan por turno todos los contextos.
pub struct Comunes {
    paginas: (u64, u64),
    ordenes: (u64, u64),
    atributos: (u64, u64),
    /// La imagen inicial de un contexto.
    dorada: Vec<u8>,
}

/// Lo propio de un canal.
pub struct Contexto {
    imagen: (u64, u64),
    lista: (u64, u64),
}

/// Lo que guardan los atributos entre etapas, para toda la placa.
fn largo_atributos(g: &Graficos) -> u64 {
    let (a, t) = (&g.ajustes, &g.topologia);
    if g.chip.familia < Familia::Pascal {
        return u64::from(0x20 * (a.atributos_max + a.alfa_max) * t.tpc_total);
    }
    let por_tpc = if a.interrumpible != 0 { a.interrumpible } else { a.atributos_max };
    let total = a.alfa_max * t.tpc_total + por_tpc * a.ppc as u32 * t.ppc_max * t.gpc as u32;
    (u64::from(total) * 0x20 + 128).next_multiple_of(128)
}

impl Comunes {
    /// Reserva la memoria y genera el contexto inicial, con el motor ya en
    /// marcha y ningún canal en él.
    pub fn nuevos(regs: &Registros, g: &Graficos, vram: &mut Vram) -> Result<Comunes, Fallo> {
        let mut c = Comunes { paginas: (0, 0), ordenes: (0, 0), atributos: (0, 0), dorada: Vec::new() };
        let r = (|| -> Result<(), Fallo> {
            let mut pedir = |largo: u64| vram.reservar(largo, 0x1000).map(|d| (d, largo));
            c.paginas = pedir(u64::from(g.ajustes.paginas))?;
            c.ordenes = pedir(ORDENES)?;
            c.atributos = pedir(largo_atributos(g).next_multiple_of(0x1000))?;
            c.generar(regs, g, vram)
        })();
        if let Err(f) = r {
            c.soltar(vram);
            return Err(f.en("contexto gráfico inicial"));
        }
        Ok(c)
    }

    pub fn soltar(&mut self, vram: &mut Vram) {
        for t in [&mut self.paginas, &mut self.ordenes, &mut self.atributos] {
            if t.1 != 0 {
                vram.liberar(t.0, t.1);
                *t = (0, 0);
            }
        }
    }

    /// Mapea lo común en el espacio de un canal.
    fn mapear(&self, regs: &Registros, g: &Graficos, e: &mut Espacio, vram: &mut Vram) -> Result<(), Fallo> {
        e.mapear(regs, vram, VA_PAGINAS, self.paginas.0, self.paginas.1, Permisos::PROPIO)?;
        e.mapear(regs, vram, VA_ORDENES, self.ordenes.0, self.ordenes.1, Permisos::PROPIO)?;
        let p = if g.chip.familia >= Familia::Pascal { Permisos::PROPIO } else { Permisos::COMUN };
        e.mapear(regs, vram, VA_ATRIBUTOS, self.atributos.0, self.atributos.1, p)
    }

    /// Los registros que dicen dónde está lo común. Al generar el contexto se
    /// escriben; en cada canal van en su lista.
    fn direcciones(&self, regs: &Registros, g: &Graficos, w: &mut dyn FnMut(usize, u32)) {
        let (a, t) = (&g.ajustes, &g.topologia);
        let f = g.chip.familia;
        // La memoria de páginas del motor.
        let base = (VA_PAGINAS >> 8) as u32;
        w(0x40_800c, base);
        w(0x40_8010, if f >= Familia::Pascal { 0x8007_d800 } else { 0x8000_0000 });
        w(0x41_9004, base);
        w(0x41_9008, 0);
        if f < Familia::Pascal {
            w(0x40_64cc, 0x8000_0000);
            if f >= Familia::Maxwell1 {
                w(0x41_8e30, 0x8000_0000);
            }
        }
        // La cola de estado.
        let base = (VA_ORDENES >> 8) as u32;
        let largo = 0x8000_0000 | (ORDENES >> 8) as u32;
        w(0x40_8004, base);
        w(0x40_8008, largo);
        if f == Familia::Kepler {
            w(0x41_8808, base);
            w(0x41_880c, largo);
        } else {
            w(0x41_8e24, base);
            w(0x41_8e28, largo);
        }
        w(0x40_64c8, a.profundidad.min(ORDENES as u32 / 0x20) << 16 | a.fichas);
        // Los atributos entre etapas.
        let base = (VA_ATRIBUTOS >> 12) as u32;
        let tamano = 0x8000_0000 | (largo_atributos(g) >> 7) as u32;
        w(0x41_8810, 0x8000_0000 | base);
        w(0x41_9848, 0x1000_0000 | base);
        if f >= Familia::Maxwell1 {
            w(0x41_9c2c, 0x1000_0000 | base);
        }
        match f {
            Familia::Pascal => {
                w(0x41_9b00, base);
                w(0x41_9b04, tamano);
            }
            Familia::Volta => {
                w(0x41_9e00, base);
                w(0x41_9e04, tamano);
            }
            _ => {}
        }
        if f >= Familia::Pascal {
            w(0x40_5830, a.atributos);
            w(0x40_585c, a.alfa);
        } else {
            w(0x40_5830, a.atributos << 16 | a.alfa);
        }
        w(0x40_64c4, (a.alfa / 4) << 16 | 0xffff);
        // Primero los atributos y luego la alfa; desde Pascal, al revés.
        let (mut b, mut alfa) =
            if f >= Familia::Pascal { (a.alfa_max * t.tpc_total, 0) } else { (0, a.atributos_max * t.tpc_total) };
        for g_ in 0..t.gpc {
            for p in 0..a.ppc {
                let n = t.por_ppc(g_, p);
                if n == 0 {
                    continue;
                }
                let r = |d: usize| gr::ppc(g_, p, d);
                let u = 0x41_8ea0 + (g_ * a.ppc + p) * 4;
                match f {
                    Familia::Kepler => {
                        w(r(0xc0), 1 << 28 | (a.atributos * n) << 16 | b);
                        b += a.atributos_max * n;
                        w(r(0xe4), (a.alfa * n) << 16 | alfa);
                    }
                    Familia::Maxwell1 | Familia::Maxwell2 => {
                        let bs = a.atributos * n;
                        w(r(0xc0), bs);
                        w(r(0xf4), b);
                        b += a.atributos_max * n;
                        w(r(0xe4), a.alfa * n);
                        w(r(0xf8), alfa);
                        w(u, (bs / 3) << 16 | bs);
                    }
                    Familia::Pascal | Familia::Volta => {
                        let bs = a.atributos * t.ppc_max;
                        if a.interrumpible == 0 {
                            w(r(0xc0), bs);
                        } else {
                            w(r(0xc0), a.interrumpible * t.ppc_max);
                            if f == Familia::Pascal {
                                w(gr::gpc(g_, 0x0c44 + p * 4), bs);
                            }
                        }
                        w(r(0xf4), b);
                        w(r(0xf0), bs);
                        b += if a.interrumpible == 0 { a.atributos_max } else { a.interrumpible } * t.ppc_max;
                        w(r(0xe4), a.alfa * n);
                        w(r(0xf8), alfa);
                        w(u, bs);
                    }
                }
                alfa += a.alfa_max * n;
            }
        }
        if f >= Familia::Pascal {
            let v = if a.interrumpible == 0 { 0 } else { 0x100 };
            w(if a.interrumpible == 0 { 0x41_8eec } else { 0x41_81e4 }, v);
            w(0x41_befc, v);
        }
        if f == Familia::Kepler {
            for r in [0x17_e91c, 0x17_e920] {
                w(r, regs.leer32(r));
            }
        }
    }

    fn generar(&mut self, regs: &Registros, g: &Graficos, vram: &mut Vram) -> Result<(), Fallo> {
        let volta = g.chip.familia == Familia::Volta;
        let vaciar = |v: u32| {
            regs.escribir32(0x40_4170, v);
            espera::hasta(PLAZO_US, || regs.leer32(0x40_4170) & 0x10 == 0)
        };
        let soltar_relojes = |si: bool| {
            if volta {
                for r in [0x40_988c, 0x41_a88c, 0x40_8a14] {
                    regs.cambiar32(r, 0x10, if si { 0x10 } else { 0 });
                    regs.asentar(r);
                }
            }
        };
        let primero = vaciar(0x12);
        soltar_relojes(true);
        // Reinicio de lo que FECS gobierna, sin tocar a FECS.
        regs.escribir32(0x40_9614, 0x70);
        espera::pausa_us(10);
        regs.cambiar32(0x40_9614, 0x700, 0x700);
        espera::pausa_us(10);
        regs.asentar(0x40_9614);
        soltar_relojes(false);
        if !vaciar(0x10) || !primero {
            return Err(Fallo::plazo(&format!("el motor no se vacía ({})", g.estado(regs))));
        }
        regs.escribir32(0x40_802c, 1);

        let largo = DELANTE + u64::from(g.tamano).next_multiple_of(0x1000);
        let mut espacio = Espacio::nuevo(regs, &g.chip, vram)?;
        let mut reservas: Vec<(u64, u64)> = Vec::new();
        let r = (|| -> Result<Vec<u8>, Fallo> {
            let inst = vram.reservar(0x1000, 0x1000)?;
            reservas.push((inst, 0x1000));
            let datos = vram.reservar(largo, 0x1000)?;
            reservas.push((datos, largo));
            mmu::limpiar(vram, inst, 0x1000)?;
            mmu::limpiar(vram, datos, largo)?;
            self.mapear(regs, g, &mut espacio, vram)?;
            espacio.mapear(regs, vram, VA_CONTEXTO, datos, largo, Permisos::COMUN)?;
            espacio.unir(regs, inst);
            mmu::escribir64(regs, inst + 0x210, VA_CONTEXTO + DELANTE | 4);
            espacio.invalidar(regs)?;
            g.tomar_contexto(regs, inst)?;
            if g.firmado() {
                for (d, v) in [(0x1c, 1), (0x20, 0), (0x28, 0), (0x2c, 0)] {
                    mem::escribir32(regs, datos + d, v);
                }
                mem::asentar(regs)?;
            }
            self.estado_inicial(regs, g)?;
            g.guardar_contexto(regs, inst)?;
            let mut imagen = vec![0u8; g.tamano as usize];
            vram.bar1().0.leer(datos + DELANTE, &mut imagen).map_err(|e| Fallo::sistema("MemoriaLeer", e))?;
            mmu::escribir64(regs, inst + 0x210, 0);
            mem::asentar(regs)?;
            Ok(imagen)
        })();
        let r = r.and_then(|imagen| espacio.invalidar(regs).map(|()| imagen));
        for (d, l) in reservas {
            vram.liberar(d, l);
        }
        espacio.soltar(vram);
        self.dorada = r?;
        Ok(())
    }

    /// Escribe en el motor todo el estado con que empieza un contexto.
    fn estado_inicial(&self, regs: &Registros, g: &Graficos) -> Result<(), Fallo> {
        let f = g.chip.familia;
        let conjunto = g.chip.conjunto;
        let poner = |r: usize, v: u32| regs.cambiar32(r, v, v);
        g.congelar(regs, true);
        match &g.programas {
            Programas::Propios(t) => {
                for lista in [t.centro, t.gpc_0, t.zcull, t.gpc_1, t.tpc, t.ppc] {
                    gr::escribir_lista(regs, lista);
                }
            }
            Programas::Firmados { contexto, .. } => gr::escribir_pares(regs, contexto),
        }
        if f == Familia::Volta {
            regs.cambiar32(0x41_9bd8, 0x700, 0);
        }
        g.quieto(regs)?;
        let plazo = regs.leer32(0x40_4154);
        regs.escribir32(0x40_4154, 0);
        self.direcciones(regs, g, &mut |r, v| regs.escribir32(r, v));
        if f != Familia::Volta {
            poner(0x41_8c6c, 1);
        }
        poner(0x41_980c, 0x10);
        poner(0x41_be08, 4);
        poner(0x40_64c0, 0x8000_0000);
        poner(0x40_5800, 0x0800_0000);
        poner(0x41_9c00, 8);
        repartir(regs, g);
        g.quieto(regs)?;
        if f == Familia::Volta {
            regs.cambiar32(0x40_0088, 0x0006_0000, 0);
        }
        match &g.programas {
            Programas::Propios(t) => ordenes(regs, g, gr::filas(t.ordenes))?,
            Programas::Firmados { ordenes: o, .. } => ordenes(regs, g, o.iter().copied())?,
        }
        if f == Familia::Volta {
            ordenes(regs, g, gr::filas(tablas::GV100_POR_SUBCONTEXTO))?;
            poner(0x40_0088, 0x0006_0000);
        }
        regs.escribir32(0x40_4154, plazo);
        let metodo = |clase: u32, m: u32, dato: u32| {
            regs.escribir32(0x40_448c, dato);
            regs.escribir32(0x40_4488, 0x8000_0000 | clase | m << 14);
        };
        match &g.programas {
            Programas::Propios(t) => {
                for (clase, lista) in t.metodos {
                    for (m, v) in gr::filas(core::slice::from_ref(lista)) {
                        metodo(*clase, m, v);
                    }
                }
            }
            Programas::Firmados { metodos, .. } => {
                for &(d, v) in metodos {
                    metodo(d & 0xffff, (d & 0xffff_0000) >> 14, v);
                }
            }
        }
        g.congelar(regs, false);
        match conjunto {
            0xf0 | 0xf1 => poner(0x41_9eb0, 0x1000),
            0x117 | 0x118 => {
                poner(0x41_9e00, 0x0080_8080);
                for r in [0x41_9ccc, 0x41_9f80, 0x41_9f88] {
                    poner(r, 0x8000_0000);
                }
            }
            0x120 | 0x124 | 0x126 => {
                regs.escribir32(0x41_8e94, 0xc423_0000);
                regs.escribir32(0x41_8e4c, 0x7000_0000);
            }
            0x132 => regs.cambiar32(0x40_8840, 3, 0),
            _ => {}
        }
        if matches!(f, Familia::Maxwell2 | Familia::Pascal) {
            regs.cambiar32(0x41_9a3c, 0x14, 0);
        }
        g.quieto(regs)
    }

    /// Un contexto nuevo en el espacio y el bloque de instancia de un canal.
    pub fn contexto(&self, regs: &Registros, g: &Graficos, vram: &mut Vram, e: &mut Espacio, inst: u64) -> Result<Contexto, Fallo> {
        let largo = (self.dorada.len() as u64).next_multiple_of(0x1000);
        let mut c = Contexto { imagen: (0, 0), lista: (0, 0) };
        let r = (|| -> Result<(), Fallo> {
            c.imagen = (vram.reservar(largo, 0x1000)?, largo);
            c.lista = (vram.reservar(0x1000, 0x1000)?, 0x1000);
            self.rehacer(regs, g, vram, &c)?;
            self.mapear(regs, g, e, vram)?;
            e.mapear(regs, vram, VA_LISTA, c.lista.0, c.lista.1, Permisos::PROPIO)?;
            e.mapear(regs, vram, VA_CONTEXTO, c.imagen.0, largo, Permisos::PROPIO)?;
            mmu::escribir64(regs, inst + 0x210, VA_CONTEXTO | 4);
            Ok(())
        })();
        if let Err(f) = r {
            c.soltar(vram);
            return Err(f);
        }
        Ok(c)
    }

    /// Deja la imagen de un contexto como recién creada.
    pub fn rehacer(&self, regs: &Registros, g: &Graficos, vram: &Vram, c: &Contexto) -> Result<(), Fallo> {
        let mut lista: Vec<u8> = Vec::new();
        self.direcciones(regs, g, &mut |r, v| {
            lista.extend_from_slice(&(r as u32).to_le_bytes());
            lista.extend_from_slice(&v.to_le_bytes());
        });
        if lista.len() as u64 > c.lista.1 {
            return Err(Fallo::protocolo(format!("la lista de registros del contexto mide {:#x} bytes", lista.len())));
        }
        let cuantos = (lista.len() / 8) as u32;
        mmu::volcar(vram, c.lista.0, &lista)?;
        mmu::volcar(vram, c.imagen.0, &self.dorada)?;
        let w = |d: u64, v: u32| mem::escribir32(regs, c.imagen.0 + d, v);
        if g.firmado() {
            w(0xf4, 0);
            w(0xf8, 0);
            w(0x10, cuantos);
            w(0x14, VA_LISTA as u32);
            w(0x18, (VA_LISTA >> 32) as u32);
            w(0x1c, 1);
            w(0x20, 0);
            w(0x28, 0);
            w(0x2c, 0);
        } else {
            w(0x00, cuantos);
            w(0x04, (VA_LISTA >> 8) as u32);
        }
        Ok(())
    }
}

impl Contexto {
    pub fn soltar(&mut self, vram: &mut Vram) {
        for t in [&mut self.imagen, &mut self.lista] {
            if t.1 != 0 {
                vram.liberar(t.0, t.1);
                *t = (0, 0);
            }
        }
    }
}

/// Reparte el trabajo entre las unidades que hay: numera los procesadores y
/// dice a cada etapa cuántos TPC tiene cada GPC.
fn repartir(regs: &Registros, g: &Graficos) {
    let (a, t) = (&g.ajustes, &g.topologia);
    let f = g.chip.familia;
    let w = |r: usize, v: u32| regs.escribir32(r, v);
    for (n, &(gp, tp)) in t.procesadores.iter().enumerate() {
        let n = n as u32;
        let tp = if f == Familia::Volta { t.tpc_sin_ppc(gp, tp) } else { tp };
        match f {
            Familia::Volta => w(gr::tpc(gp, tp, 0x608), n),
            _ => w(gr::tpc(gp, tp, 0x698), n),
        }
        if f == Familia::Kepler {
            w(gr::tpc(gp, tp, 0x4e8), n);
        }
        w(gr::gpc(gp, 0x0c10 + tp * 4), n);
        w(gr::tpc(gp, tp, 0x088), n);
        if f <= Familia::Maxwell1 {
            w(gr::gpc(gp, 0x0c08), t.tpc[gp]);
            w(gr::gpc(gp, 0x0c8c), t.tpc[gp]);
        }
    }
    let por_gpc = (0..t.gpc).fold(0u32, |v, i| v | t.tpc[i] << (i * 4));
    for r in [0x40_5870, 0x40_6028] {
        w(r, por_gpc);
        for i in 1..4 {
            w(r + i * 4, 0);
        }
    }
    cuadros(regs, g);
    if f <= Familia::Maxwell1 {
        alfa_beta(regs, g);
    }
    // Qué TPC se saltan para que cada PPC reciba lo mismo.
    let mut saltos = [0u32; 8];
    if f >= Familia::Maxwell2 {
        for i in 0..t.gpc {
            for &todos in &t.ppc[i] {
                let mut quedan = todos;
                for _ in t.ppc_min..todos.count_ones() {
                    quedan &= quedan.wrapping_sub(1);
                }
                saltos[i / 4] |= (quedan ^ todos) << (i % 4 * 8);
            }
        }
    }
    for (i, v) in saltos.into_iter().enumerate() {
        w(0x40_64d0 + i * 4, v);
    }
    if f >= Familia::Maxwell1 {
        w(0x40_6500, u32::from(f == Familia::Maxwell1));
    }
    w(0x40_5b00, t.tpc_total << 8 | t.gpc as u32);
    match g.chip.conjunto {
        0xe4 | 0xe6 | 0xe7 => regs.cambiar32(0x41_9f78, 9, 0),
        _ if f <= Familia::Maxwell1 => regs.cambiar32(0x41_9f78, 8, 0),
        _ => {}
    }
    if matches!(f, Familia::Maxwell2 | Familia::Pascal) {
        let v = (0..t.gpc).fold(0u32, |v, i| v | ((1u32 << t.tpc[i]) - 1).checked_shl(i as u32 * a.tpc_por_gpc).unwrap_or(0));
        w(0x40_41c4, v);
    }
    if f >= Familia::Maxwell2 {
        let mut orden = [0u32; 16];
        let mut por_gpc = [0u32; 16];
        for (n, &(gp, tp)) in t.procesadores.iter().enumerate() {
            if let Some(o) = orden.get_mut(n / 4) {
                *o |= ((gp as u32) << 4 | tp as u32) << (n % 4 * 8);
            }
            // Hasta cuatro TPC por palabra; desde Pascal los demás siguen
            // después de los GPC.
            if let Some(p) = por_gpc.get_mut(gp + a.gpc * (tp / 4)) {
                *p |= (n as u32) << (tp % 4 * 8);
            }
        }
        for (i, v) in orden.iter().enumerate().take(t.tpc_total.div_ceil(4) as usize) {
            w(0x40_5b60 + i * 4, *v);
        }
        let cuantos = if f == Familia::Maxwell2 { t.gpc } else { 16 };
        for (i, v) in por_gpc.iter().enumerate().take(cuantos) {
            w(0x40_5ba0 + i * 4, *v);
        }
    }
}

/// Qué GPC pinta cada cuadro de la pantalla.
fn cuadros(regs: &Registros, g: &Graficos) {
    let t = &g.topologia;
    let w = |r: usize, v: u32| regs.escribir32(r, v);
    let total = t.tpc_total;
    let cabeza = total << 8 | t.salto;
    w(0x41_8bb8, cabeza);
    let volta = g.chip.familia == Familia::Volta;
    let (cuantos, mascara) = if volta { ((g.ajustes.gpc * g.ajustes.tpc_por_gpc as usize).div_ceil(6), 0x1f) } else { (6, 7) };
    for i in 0..cuantos {
        let mut v = 0;
        for j in 0..6 {
            // Las primeras familias solo llenan 32 cuadros.
            if volta || i * 6 + j < 32 {
                v |= (t.cuadros.get(i * 6 + j).map_or(0xff, |&c| u32::from(c)) & mascara) << (j * 5);
            }
        }
        for r in [0x41_8b08, 0x41_bf00, 0x40_780c] {
            w(r + i * 4, v);
        }
    }
    w(0x40_78bc, cabeza);
    if volta {
        w(0x41_bfd0, cabeza);
        for i in 0..5u32 {
            let resto = |j: u32| (1u32 << (1 + i * 4 + j)) % total;
            w(0x41_bfb0 + i as usize * 4, resto(3) << 24 | resto(2) << 16 | resto(1) << 8 | resto(0));
        }
        return;
    }
    let (mut divisor, mut corrido) = (total, 0);
    while divisor < 16 {
        divisor <<= 1;
        corrido += 1;
    }
    w(0x41_bfd0, cabeza | divisor << 16 | corrido << 21 | (32 % divisor) << 24);
    w(0x41_bfe4, (1..7u32).fold(0, |v, i| v | ((1 << (i + 5)) % divisor) << ((i - 1) * 5)));
}

/// Cómo se parten los TPC entre las dos clases de trabajo de geometría, para
/// cada una de las 32 proporciones.
fn alfa_beta(regs: &Registros, g: &Graficos) {
    let (a, t) = (&g.ajustes, &g.topologia);
    for i in 0..32u32 {
        let mut para_alfa = (t.tpc_total * i / 32).max(1);
        let mut para_beta = t.tpc_total.saturating_sub(para_alfa);
        let mut alfa = para_alfa < para_beta;
        let (mut ma, mut mb) = (0u64, 0u64);
        for gp in 0..t.gpc.min(GPC_MAX) {
            for p in 0..a.ppc {
                let todos = t.ppc[gp][p];
                let n = todos.count_ones();
                let de_alfa = if alfa {
                    if para_alfa != 0 { n } else { 0 }
                } else {
                    n - if para_beta != 0 { n } else { 0 }
                };
                let de_beta = n - de_alfa;
                let mut m = todos;
                for _ in de_alfa..n {
                    m &= m.wrapping_sub(1);
                }
                ma |= u64::from(m) << (gp * 8);
                mb |= u64::from(m ^ todos) << (gp * 8);
                para_alfa -= de_alfa.min(para_alfa);
                para_beta -= de_beta.min(para_beta);
                if n != 0 {
                    alfa = !alfa;
                }
            }
        }
        for j in (0..t.gpc).step_by(4) {
            let d = i as usize * 0x20 + j;
            regs.escribir32(0x40_6800 + d, (ma >> (j * 8)) as u32);
            regs.escribir32(0x40_6c00 + d, (mb >> (j * 8)) as u32);
        }
    }
}

/// Las órdenes internas que ponen el estado que no tiene registro.
fn ordenes(regs: &Registros, g: &Graficos, lista: impl Iterator<Item = Escritura>) -> Result<(), Fallo> {
    regs.escribir32(0x40_0208, 0x8000_0000);
    let mut anterior = None;
    for (d, v) in lista {
        if anterior != Some(v) {
            regs.escribir32(0x40_0204, v);
            anterior = Some(v);
        }
        regs.escribir32(0x40_0200, d);
        if d & 0xffff == 0xe100 {
            g.quieto(regs)?;
        }
        if !espera::hasta(PLAZO_US, || regs.leer32(0x40_0700) & 4 == 0) {
            return Err(Fallo::plazo(&format!("el motor no toma la orden interna {d:#x} = {v:#x} ({})", g.estado(regs))));
        }
    }
    regs.escribir32(0x40_0208, 0);
    Ok(())
}
