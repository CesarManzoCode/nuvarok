//! El dibujo de la ventana. De una vez a otra solo se repintan los renglones
//! que cambiaron; una división entera, cuando cambia algo suyo que no son sus
//! renglones.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use aspecto::Caja;
use dibujo::efectos::Imagen;
use dibujo::rejilla::{Celda, FormaCursor, Que, Reglas, Trozo, adorno, columnas_de, mezcla_por_ciento, pintar_linea, trazo};
use dibujo::{Lienzo, Rect, imagenes};
use nv::tiempo::Instante;

use super::lamina::Lamina;
use super::modal::{Modal, filtradas};
use super::config::Opciones;
use super::Terminal;
use biblioteca as nv;

/// Lo que se guarda entre dibujos.
#[derive(Default)]
pub struct Fondo {
    /// Las pinturas de fondo escritas, ya leídas.
    cajas: Vec<(String, Rc<Caja>)>,
    logo: Option<(String, Option<letras::imagen::Imagenes>)>,
    renglon: Vec<Celda>,
    firma_barra: u64,
}

impl Fondo {
    pub fn olvidar(&mut self) {
        self.cajas.clear();
        self.logo = None;
        self.firma_barra = 0;
    }
}

fn con_alfa(color: u32, alfa: u32) -> u32 {
    (color & 0x00ff_ffff) | ((color >> 24) * alfa.min(255) / 255) << 24
}

fn mezclar_firma(f: u64, v: u64) -> u64 {
    (f ^ v).wrapping_mul(0x100_0000_01b3).rotate_left(17)
}

fn firma_de_texto(f: u64, t: &str) -> u64 {
    t.bytes().fold(mezclar_firma(f, t.len() as u64), |f, b| mezclar_firma(f, u64::from(b)))
}

/// Las celdas de un texto, para escribirlo con la letra de la terminal.
fn celdas_de(texto: &str, frente: u32, adornos: u8, v: &mut Vec<Celda>) {
    for c in texto.chars().filter(|c| !c.is_control()) {
        let ancho = columnas_de(c);
        if ancho == 0 {
            continue;
        }
        let celda = Celda { c, frente, fondo: 0, marca: '\0', adornos: adornos | if ancho == 2 { adorno::ANCHA } else { 0 }, subrayado: 0, color_subrayado: 0, enlace: 0 };
        v.push(celda);
        if ancho == 2 {
            v.push(Celda { c: '\0', ..celda });
        }
    }
}

fn adornos_de(estilo: &str) -> u8 {
    match estilo {
        "negrita" => adorno::NEGRITA,
        "cursiva" => adorno::CURSIVA,
        "negrita_cursiva" => adorno::NEGRITA | adorno::CURSIVA,
        _ => 0,
    }
}

/// Una punta de `r` rellena: `angulo`, `inclinado` o `redondo`; `izquierda`
/// dice hacia dónde apunta.
fn punta(l: &mut Lienzo<'_>, r: Rect, clase: &str, izquierda: bool, color: u32) {
    let (w, h) = (r.ancho, r.alto.max(1));
    for y in 0..h {
        let n = match clase {
            "inclinado" => w * (h - y) / h,
            "redondo" => {
                // Media elipse, por la distancia al centro.
                let d = i64::from((2 * y + 1 - h).abs());
                let resto = i64::from(h) * i64::from(h) - d * d;
                (i64::from(w) * resto.isqrt() / i64::from(h)) as i32
            }
            _ => w * (h - (2 * y + 1 - h).abs()) / h,
        };
        let x = if izquierda { r.x + w - n } else { r.x };
        l.llenar(Rect::nuevo(x, r.y + y, n, 1), color);
    }
}

/// Las columnas `[desde, hasta)` que hay que rehacer para pasar de `antes` a
/// `ahora`, con las de `mancha` aunque digan lo mismo. Llega hasta los espacios
/// de los lados: las ligaduras y lo que una letra se sale no los cruzan.
fn tramo_sucio(antes: &[Celda], ahora: &[Celda], mancha: Option<(i32, i32)>) -> Option<(i32, i32)> {
    let n = ahora.len();
    if antes.len() != n {
        return Some((0, n as i32));
    }
    let distinta = |k: &usize| antes[*k] != ahora[*k];
    let cambio = (0..n).find(distinta).map(|a| (a, (a..n).rev().find(distinta).unwrap_or(a) + 1));
    let mancha = mancha.filter(|_| n > 0).map(|(a, b)| (a.clamp(0, n as i32 - 1) as usize, (b + 1).clamp(1, n as i32) as usize));
    let (mut a, mut b) = match (cambio, mancha) {
        (Some(x), Some(y)) => (x.0.min(y.0), x.1.max(y.1)),
        (x, y) => x.or(y)?,
    };
    let vacia = |k: usize| [&antes[k], &ahora[k]].iter().all(|c| c.c == ' ' && c.marca == '\0');
    while a > 0 && !vacia(a - 1) {
        a -= 1;
    }
    while b < n && !vacia(b) {
        b += 1;
    }
    Some((a.saturating_sub(2) as i32, (b + 2).min(n) as i32))
}

/// Sube `sube` píxeles lo dibujado en `r` (lo baja si es negativo).
fn correr(l: &mut Lienzo<'_>, r: Rect, sube: i32) {
    let r = r.cruzar(&l.todo());
    let alto = r.alto - sube.abs();
    if sube == 0 || alto <= 0 {
        return;
    }
    let paso = l.paso;
    let en = |y: i32| y as usize * paso + r.x as usize;
    for k in 0..alto {
        let (de, a) = if sube > 0 { (r.y + k + sube, r.y + k) } else { (r.y + alto - 1 - k, r.y + alto - 1 - k - sube) };
        l.pixeles.copy_within(en(de)..en(de) + r.ancho as usize, en(a));
    }
}

impl Terminal<'_> {
    /// La pintura de fondo escrita, ya leída.
    fn caja_de_fondo(&mut self, fondo: &str) -> Rc<Caja> {
        if let Some(x) = self.fondo.cajas.iter().find(|x| x.0 == fondo) {
            return x.1.clone();
        }
        let mut caja = Caja::vacia(self.app.estilos.escala);
        if let Err(e) = caja.aplicar("fondo", fondo, &mut self.app.recursos) {
            nv::eprintln!("terminal: fondo: {}", e);
        }
        let caja = Rc::new(caja);
        self.fondo.cajas.push((String::from(fondo), caja.clone()));
        caja
    }

    /// El tinte y la opacidad, sobre el fondo ya puesto en `r`.
    fn tenir(&self, l: &mut Lienzo<'_>, r: Rect, op: &Opciones, en_hueco: bool) {
        let c = &op.colores;
        if c.tinte > 0 {
            let cuanto = if en_hueco { c.tinte * c.tinte_huecos / 100 } else { c.tinte };
            let color = op.apariencia.fondo.unwrap_or(self.app.tema.fondo);
            l.llenar(r, (color & 0x00ff_ffff) | (cuanto * 255 / 100) << 24);
        }
        let opacidad = self.opacidad.unwrap_or(c.opacidad);
        if opacidad < 100 {
            let zona = r.cruzar(&l.recorte());
            for y in zona.y..zona.abajo() {
                if let Some((_, p)) = l.renglon(y, zona.x, zona.ancho) {
                    p.iter_mut().for_each(|p| *p = con_alfa(*p, opacidad * 255 / 100));
                }
            }
        }
    }

    /// El píxel del fondo, si es el mismo en toda la ventana.
    fn fondo_liso(&mut self, perfil: &str, solido: Option<u32>, en_hueco: bool) -> Option<u32> {
        let op = self.opciones_de(perfil);
        let mut uno = [solido.unwrap_or(0)];
        let mut l = Lienzo::nuevo(&mut uno, 1, 1, 1)?;
        let r = l.todo();
        if solido.is_none() {
            let fondo = &op.colores.fondo;
            let color = if fondo.is_empty() { self.app.estilos.ventana.caja.lisa() } else { self.caja_de_fondo(fondo).lisa() };
            l.llenar(r, color?);
        }
        self.tenir(&mut l, r, &op, en_hueco);
        Some(uno[0])
    }

    /// El fondo de la terminal en `r`: la pintura escrita (o la de la ventana),
    /// o el color que puso un programa.
    fn pintar_fondo(&mut self, l: &mut Lienzo<'_>, r: Rect, perfil: &str, solido: Option<u32>, en_hueco: bool) {
        if let Some(color) = self.fondo_liso(perfil, solido, en_hueco) {
            return l.poner(r, color);
        }
        let op = self.opciones_de(perfil);
        let c = &op.colores;
        let todo = Rect::nuevo(0, 0, l.ancho, l.alto);
        let antes = l.recortar(r.cruzar(&l.recorte()));
        l.poner(r, 0);
        if c.fondo.is_empty() {
            let ventana = self.app.estilos.ventana.clone();
            aspecto::pintar(l, todo, &ventana.caja, &mut self.app.recursos);
        } else {
            let caja = self.caja_de_fondo(&c.fondo);
            aspecto::pintar(l, todo, &caja, &mut self.app.recursos);
        }
        self.tenir(l, r, &op, en_hueco);
        l.recortar(antes);
    }

    /// Un texto con la letra de la terminal desde (x, y); devuelve su ancho.
    fn escribir(&mut self, l: &mut Lienzo<'_>, x: i32, y: i32, texto: &str, frente: u32, adornos: u8) -> i32 {
        let i = self.tipografia("");
        let mut v = core::mem::take(&mut self.fondo.renglon);
        v.clear();
        celdas_de(texto, frente, adornos, &mut v);
        self.tipografias[i].1.renglon(l, x, y, &v, None);
        let ancho = v.len() as i32 * self.tipografias[i].1.metrica.ancho;
        self.fondo.renglon = v;
        ancho
    }

    fn ancho_de_texto(&mut self, texto: &str) -> i32 {
        let i = self.tipografia("");
        texto.chars().map(|c| columnas_de(c) as i32).sum::<i32>() * self.tipografias[i].1.metrica.ancho
    }

    fn titulo_con(&self, formato: &str, panel: usize, numero: usize, total: usize, acomodo: &str, divisiones: usize) -> String {
        let p = &self.paneles[panel];
        let actividad = if p.actividad { p.op.pestanas.actividad.as_str() } else { "" };
        formato
            .replace("{titulo}", p.titulo())
            .replace("{numero}", &format!("{}", numero))
            .replace("{total}", &format!("{}", total))
            .replace("{campana}", if p.campana { "! " } else { "" })
            .replace("{actividad}", actividad)
            .replace("{acomodo}", acomodo)
            .replace("{divisiones}", &format!("{}", divisiones))
    }

    fn titulos_de_pestanas(&mut self) -> Vec<(usize, String)> {
        let op = self.opciones_de("");
        let p = &op.pestanas;
        let total = self.pestanas.len();
        let mut v = Vec::with_capacity(total);
        for (k, t) in self.pestanas.iter().enumerate() {
            let Some(i) = self.indice(t.activo) else { continue };
            let formato = if k == self.actual && !p.titulo_activa.is_empty() { &p.titulo_activa } else { &p.titulo };
            let mut texto = self.titulo_con(formato, i, k + 1, total, &t.acomodo, t.ids.len());
            if let Some(nombre) = &t.nombre {
                texto = self.titulo_con(&formato.replace("{titulo}", nombre), i, k + 1, total, &t.acomodo, t.ids.len());
            }
            // La marca de cualquiera de sus divisiones es la de la pestaña.
            if t.ids.iter().any(|id| self.paneles.iter().any(|p| p.id == *id && p.campana && *id != t.activo)) {
                texto.insert_str(0, "! ");
            }
            if p.titulo_maximo > 0 && texto.chars().count() > p.titulo_maximo {
                texto = texto.chars().take(p.titulo_maximo.saturating_sub(1)).chain(['…']).collect();
            }
            if p.filtro.is_empty() || texto.contains(p.filtro.as_str()) || k == self.actual {
                v.push((k, texto));
            }
        }
        v
    }

    /// Los rectángulos de cada pestaña en la barra; `None` = el botón de nueva.
    pub(super) fn zonas_de_pestanas(&mut self) -> Vec<(Option<usize>, Rect, String)> {
        let op = self.opciones_de("");
        let p = &op.pestanas;
        let i = self.tipografia("");
        let w = self.tipografias[i].1.metrica.ancho;
        let barra = self.barra_en;
        let extra = match p.estilo.as_str() {
            "desvanecido" => 2 * p.desvanecido.len().saturating_sub(1) as i32 + 2,
            "separador" | "propio" => 0,
            _ => 4,
        };
        let entre = if p.estilo == "separador" { self.ancho_de_texto(&p.separador) + 2 * w } else { 0 };
        let mut titulos = self.titulos_de_pestanas();
        let nueva = p.boton_nueva.then_some(3 * w);
        let mut anchos = Vec::with_capacity(titulos.len());
        for t in &titulos {
            anchos.push(self.ancho_de_texto(&t.1) + extra * w);
        }
        let total = |a: &[i32]| a.iter().sum::<i32>() + entre * a.len().saturating_sub(1) as i32 + nueva.unwrap_or(0);
        // Sin lugar, todas se recortan parejo.
        if total(&anchos) > barra.ancho && !anchos.is_empty() {
            let cada = ((barra.ancho - nueva.unwrap_or(0)) / anchos.len() as i32 - entre).max(w);
            let caben = (cada / w - extra).max(1) as usize;
            for (t, a) in titulos.iter_mut().zip(&mut anchos) {
                if t.1.chars().count() > caben {
                    t.1 = t.1.chars().take(caben.saturating_sub(1)).chain(['…']).collect();
                }
                *a = (*a).min(cada);
            }
        }
        let sobra = (barra.ancho - total(&anchos)).max(0);
        let mut x = barra.x
            + match p.alinear.as_str() {
                "centro" => sobra / 2,
                "derecha" => sobra,
                _ => 0,
            };
        let mut v = Vec::with_capacity(titulos.len() + 1);
        for ((k, texto), a) in titulos.into_iter().zip(anchos) {
            v.push((Some(k), Rect::nuevo(x, barra.y, a, barra.alto), texto));
            x += a + entre;
        }
        if let Some(a) = nueva {
            v.push((None, Rect::nuevo(x, barra.y, a, barra.alto), String::from("+")));
        }
        v
    }

    pub(super) fn clic_en_pestanas(&mut self, x: i32, y: i32, botones: u32) {
        let zona = self.zonas_de_pestanas().into_iter().find(|z| z.1.contiene(x, y)).map(|z| z.0);
        match zona {
            // El del medio cierra.
            Some(Some(k)) if botones & 4 != 0 => {
                let ids = self.pestanas[k].ids.clone();
                if !self.cerrar_con_cuidado(&ids, "cerrar_pestana") {
                    ids.into_iter().for_each(|id| self.cerrar_panel(id));
                } else {
                    self.ir_pestana(k);
                }
            }
            Some(Some(k)) => self.ir_pestana(k),
            Some(None) => self.ejecutar("pestana_nueva"),
            None => {}
        }
    }

    fn pintar_barra(&mut self, l: &mut Lienzo<'_>, entera: bool) -> Rect {
        let barra = self.barra_en;
        if barra.vacio() {
            return Rect::default();
        }
        let op = self.opciones_de("");
        let p = &op.pestanas;
        let zonas = self.zonas_de_pestanas();
        let firma = zonas.iter().fold(mezclar_firma(1, self.actual as u64), |f, z| firma_de_texto(mezclar_firma(f, z.1.x as u64), &z.2));
        let franja = Rect::nuevo(0, barra.y - self.px(p.margen_extremos), l.ancho, barra.alto + 2 * self.px(p.margen_extremos));
        if !entera && firma == self.fondo.firma_barra {
            return Rect::default();
        }
        self.fondo.firma_barra = firma;
        self.pintar_fondo(l, franja, "", None, true);
        if let Some(c) = p.margen_color {
            l.llenar(franja, c);
        }
        if let Some(c) = p.fondo {
            l.llenar(barra, c);
        }
        let fondo_barra = p.fondo.unwrap_or(op.apariencia.fondo.unwrap_or(self.app.tema.fondo));
        let i = self.tipografia("");
        let m = self.tipografias[i].1.metrica;
        let y = barra.y + (barra.alto - m.alto) / 2;
        let cuantas = zonas.len();
        for (n, (k, r, texto)) in zonas.into_iter().enumerate() {
            let (frente, fondo, estilo) = if k == Some(self.actual) { &p.activa } else { &p.inactiva };
            let (frente, fondo, adornos) = (*frente, *fondo, adornos_de(estilo));
            let ancho_texto = self.ancho_de_texto(&texto);
            let x = r.x + (r.ancho - ancho_texto).max(0) / 2;
            match p.estilo.as_str() {
                "separador" => {
                    if k == Some(self.actual) {
                        l.llenar(r, fondo);
                    }
                    let color = if k == Some(self.actual) { frente } else { self.app.tema.texto };
                    self.escribir(l, x, y, &texto, color, adornos);
                    if n + 1 < cuantas && k.is_some() {
                        let s = format!(" {} ", p.separador);
                        self.escribir(l, r.derecha(), y, &s, self.app.tema.tenue, 0);
                    }
                    continue;
                }
                "propio" => {
                    self.escribir(l, x, y, &texto, self.app.tema.texto, adornos);
                    continue;
                }
                "powerline" => {
                    let punto = m.ancho * 2;
                    l.llenar(Rect::nuevo(r.x, r.y, r.ancho - punto, r.alto), fondo);
                    punta(l, Rect::nuevo(r.derecha() - punto, r.y, punto, r.alto), &p.powerline, false, fondo);
                }
                "inclinado" => {
                    let punto = m.ancho * 2;
                    punta(l, Rect::nuevo(r.x, r.y, punto, r.alto), "inclinado", true, fondo);
                    l.llenar(Rect::nuevo(r.x + punto, r.y, r.ancho - 2 * punto, r.alto), fondo);
                    punta(l, Rect::nuevo(r.derecha() - punto, r.y, punto, r.alto), "inclinado", false, fondo);
                }
                _ => {
                    // Desvanecido: cada punta pasa del fondo de la barra al suyo.
                    let pasos = p.desvanecido.len().saturating_sub(1) as i32;
                    l.llenar(Rect::nuevo(r.x + pasos * m.ancho, r.y, r.ancho - 2 * pasos * m.ancho, r.alto), fondo);
                    for (j, por) in p.desvanecido.iter().take(pasos as usize).enumerate() {
                        let c = mezcla_por_ciento(fondo_barra, fondo, *por);
                        l.llenar(Rect::nuevo(r.x + j as i32 * m.ancho, r.y, m.ancho, r.alto), c);
                        l.llenar(Rect::nuevo(r.derecha() - (j as i32 + 1) * m.ancho, r.y, m.ancho, r.alto), c);
                    }
                }
            }
            self.escribir(l, x, y, &texto, frente, adornos);
        }
        franja
    }

    /// El color del cursor de la división.
    fn color_cursor(&self, i: usize) -> u32 {
        let p = &self.paneles[i];
        p.rejilla.colores_puestos().0.or(p.op.cursor.color).unwrap_or(self.app.tema.acento)
    }

    /// Cómo se ve ahora el cursor: (columna, línea) y forma (0 bloque, 1
    /// subrayado, 2 barra, 3 hueco).
    fn cursor_de(&self, i: usize) -> Option<((u32, u64), u8)> {
        let p = &self.paneles[i];
        let (c, f) = p.rejilla.cursor()?;
        let forma = match p.rejilla.forma_cursor() {
            FormaCursor::Bloque => 0,
            FormaCursor::Subrayado => 1,
            FormaCursor::Barra => 2,
        };
        let forma = if self.app.foco && self.activo() == p.id {
            forma
        } else {
            match p.op.cursor.sin_foco.as_str() {
                "bloque" => 0,
                "subrayado" => 1,
                "barra" => 2,
                "igual" => forma,
                "nada" => return None,
                _ => 3,
            }
        };
        Some(((c, p.rejilla.linea(f)), forma))
    }

    /// Las celdas de un renglón con todo lo que las tiñe.
    #[allow(clippy::too_many_arguments)]
    fn componer(&self, i: usize, linea: u64, enlaces: &[Trozo], cursor: Option<((u32, u64), u8)>, latido: u32, inactiva: bool, v: &mut Vec<Celda>) {
        let p = &self.paneles[i];
        let fondo_de_siempre = p.rejilla.frente_y_fondo().1;
        let c = &p.op.colores;
        let (_, sel_puesta, sel_texto) = p.rejilla.colores_puestos();
        let elegido = p.elegido();
        let mut dichos: Vec<(u32, u32, usize)> = Vec::new();
        for (texto, sin, color) in &p.marcas {
            dichos.extend(p.rejilla.donde_dice(linea, texto, *sin).into_iter().map(|r| (r.0, r.1, *color)));
        }
        // Van en orden: solo los que tocan este renglón.
        let desde = enlaces.partition_point(|t| t.hasta.0 < linea);
        let hasta = enlaces.partition_point(|t| t.desde.0 <= linea);
        let enlaces = enlaces.get(desde..hasta).unwrap_or_default();
        v.clear();
        for col in 0..p.columnas {
            let mut x = p.rejilla.celda_en(linea, col);
            if x.fondo == fondo_de_siempre {
                x.fondo = 0;
            } else if let Some(t) = c.transparentes.iter().find(|t| t.0 == x.fondo) {
                x.fondo = con_alfa(x.fondo, t.1 * 255 / 100);
            }
            for d in dichos.iter().filter(|d| col >= d.0 && col <= d.1) {
                (x.frente, x.fondo) = c.marcas[d.2];
            }
            let aqui = (linea, col);
            let en = |t: &Trozo| aqui >= t.desde && aqui <= t.hasta;
            if enlaces.iter().any(en) {
                x.adornos |= adorno::SUBRAYADO;
                x.subrayado = trazo::PUNTOS;
            }
            if p.senalado.as_ref().is_some_and(en) && p.op.enlaces.estilo > 0 {
                x.adornos |= adorno::SUBRAYADO;
                x.subrayado = p.op.enlaces.estilo;
                x.color_subrayado = p.op.enlaces.color.unwrap_or(x.frente);
            }
            if inactiva && p.op.divisiones.texto_inactivo < 100 {
                let fondo = if x.fondo == 0 { fondo_de_siempre } else { x.fondo };
                x.frente = mezcla_por_ciento(fondo, x.frente, p.op.divisiones.texto_inactivo);
            }
            if let Some((a, b, caja)) = elegido {
                let dentro = if caja {
                    linea >= a.0 && linea <= b.0 && col >= a.1.min(b.1) && col <= a.1.max(b.1)
                } else {
                    aqui >= a && aqui <= b
                };
                if dentro {
                    x.fondo = sel_puesta.or(c.seleccion_fondo).unwrap_or(self.app.tema.realce);
                    if let Some(f) = sel_texto.or(c.seleccion_frente) {
                        x.frente = f;
                    }
                }
            }
            if cursor == Some(((col, linea), 0)) && latido > 0 {
                let color = self.color_cursor(i);
                let texto = p.op.cursor.texto.unwrap_or(self.app.tema.fondo);
                let fondo = if x.fondo == 0 { fondo_de_siempre } else { x.fondo };
                let parte = latido * 100 / 255;
                x.fondo = mezcla_por_ciento(fondo, color, parte);
                x.frente = mezcla_por_ciento(x.frente, texto, parte);
            }
            v.push(x);
        }
    }

    /// Las fotos que tocan el renglón, las de debajo o las de encima del texto.
    fn pintar_fotos(&self, l: &mut Lienzo<'_>, i: usize, arriba: u64, dy: i32, encima: bool) {
        let p = &self.paneles[i];
        let (cw, ch) = (p.texto.ancho / p.columnas as i32, p.texto.alto / p.filas as i32);
        for c in p.rejilla.colocadas().filter(|c| (c.z >= 0) == encima) {
            let filas = c.linea as i64 - arriba as i64;
            if filas > i64::from(p.filas) || filas + i64::from(c.filas) < -1 {
                continue;
            }
            let destino = Rect::nuevo(
                p.texto.x + c.columna as i32 * cw + c.dentro.0,
                p.texto.y + filas as i32 * ch + c.dentro.1 + dy,
                c.medida.0,
                c.medida.1,
            );
            if destino.cruzar(&l.recorte()).vacio() {
                continue;
            }
            let [x, y, w, h] = c.parte;
            let paso = c.foto.ancho as usize;
            let Some(parte) = c.foto.pixeles.get(y as usize * paso + x as usize..) else { continue };
            if let Some(imagen) = Imagen::nueva(parte, w, h, paso) {
                imagenes::copiar(l, destino, &imagen, 0, 255, None);
            }
        }
    }

    fn pintar_logo(&mut self, l: &mut Lienzo<'_>, i: usize) {
        let d = &self.paneles[i].op.divisiones;
        if d.logo.is_empty() || d.logo_opacidad == 0 {
            return;
        }
        let area = self.paneles[i].texto;
        let (ruta, lugar, parte, opacidad) = (d.logo.clone(), d.logo_lugar.clone(), d.logo_tamano, d.logo_opacidad);
        if self.fondo.logo.as_ref().is_none_or(|x| x.0 != ruta) {
            let leida = self.leer_archivo(&ruta).and_then(|d| letras::imagen::abrir(&d).ok());
            self.fondo.logo = Some((ruta, leida));
        }
        let Some((_, Some(foto))) = &self.fondo.logo else { return };
        let Some(cuadro) = foto.cuadros.first() else { return };
        let (w, h) = (foto.ancho.max(1) as i32, foto.alto.max(1) as i32);
        let ancho = if parte == 0 { w.min(area.ancho) } else { area.ancho * parte / 100 };
        let alto = (i64::from(ancho) * i64::from(h) / i64::from(w)) as i32;
        let en = |a: bool, b: bool, hueco: i32| {
            if a {
                0
            } else if b {
                hueco
            } else {
                hueco / 2
            }
        };
        let x = area.x + en(lugar.ends_with("izquierda"), lugar.ends_with("derecha"), area.ancho - ancho);
        let y = area.y + en(lugar.starts_with("arriba"), lugar.starts_with("abajo"), area.alto - alto);
        if let Some(imagen) = Imagen::nueva(&cuadro.pixeles, foto.ancho, foto.alto, foto.ancho as usize) {
            imagenes::copiar(l, Rect::nuevo(x, y, ancho, alto), &imagen, 0, opacidad * 255 / 100, None);
        }
    }

    /// El borde, el título y lo de alrededor de una división.
    fn pintar_marco(&mut self, l: &mut Lienzo<'_>, i: usize, solido: Option<u32>) {
        let p = &self.paneles[i];
        let (id, marco, texto, titulo_en, perfil) = (p.id, p.marco, p.texto, p.titulo_en, p.perfil.clone());
        let op = p.op.clone();
        let d = &op.divisiones;
        self.pintar_fondo(l, marco, &perfil, solido, true);
        if op.colores.tinte > 0 && op.colores.tinte_huecos != 100 || texto.cruzar(&marco) != texto {
            self.pintar_fondo(l, texto, &perfil, solido, false);
        }
        if let Some(c) = d.sobrante_color {
            // Lo que rodea al texto.
            l.llenar(Rect::nuevo(marco.x, marco.y, marco.ancho, texto.y - marco.y), c);
            l.llenar(Rect::nuevo(marco.x, texto.abajo(), marco.ancho, marco.abajo() - texto.abajo()), c);
            l.llenar(Rect::nuevo(marco.x, texto.y, texto.x - marco.x, texto.alto), c);
            l.llenar(Rect::nuevo(texto.derecha(), texto.y, marco.derecha() - texto.derecha(), texto.alto), c);
        }
        let activa = self.activo() == id;
        let color = if self.paneles[i].campana {
            d.borde_campana
        } else if activa {
            d.borde_activo
        } else {
            d.borde_inactivo
        };
        let n = self.pestanas.get(self.actual).map_or(1, |t| t.ids.len());
        let g = if d.borde > 0 { self.px(d.borde).max(1) } else { 0 };
        if g > 0 && (n > 1 || d.borde_con_una) {
            if d.borde_minimo && n != 1 {
                // La raya de la activa se ve también del lado de sus vecinas.
                let area = Rect::nuevo(0, 0, l.ancho, l.alto);
                if marco.x > area.x {
                    l.llenar(Rect::nuevo(marco.x, marco.y, g, marco.alto), color);
                }
                if marco.y > area.y && marco.y > self.barra_en.abajo() {
                    l.llenar(Rect::nuevo(marco.x, marco.y, marco.ancho, g), color);
                }
            } else {
                l.marco(marco, self.px(d.borde_radio), g, color);
            }
        }
        if !titulo_en.vacio() {
            let numero = self.pestanas.get(self.actual).and_then(|t| t.ids.iter().position(|x| *x == id)).map_or(0, |k| k + 1);
            let formato = if activa && !d.titulo_panel_activo.is_empty() { &d.titulo_panel_activo } else { &d.titulo_panel };
            let s = self.titulo_con(formato, i, numero, n, "", n);
            let (frente, fondo) = if activa { d.titulo_activo } else { d.titulo_inactivo };
            l.llenar(titulo_en, fondo);
            let sobra = (titulo_en.ancho - self.ancho_de_texto(&s)).max(0);
            let x = titulo_en.x
                + match d.titulo_alinear.as_str() {
                    "izquierda" => 0,
                    "derecha" => sobra,
                    _ => sobra / 2,
                };
            let antes = l.recortar(titulo_en.cruzar(&l.recorte()));
            self.escribir(l, x, titulo_en.y, &s, frente, 0);
            l.recortar(antes);
        }
    }

    /// Si algo de lo que rodea o cubre la división se dibuja también sobre su
    /// texto: entonces los renglones no se pueden rehacer solos.
    fn tapado(&self, i: usize) -> bool {
        let p = &self.paneles[i];
        let (d, b, t) = (&p.op.divisiones, &p.op.barra, p.texto);
        let derecha = p.marco.derecha() - t.derecha();
        let aire = (t.x - p.marco.x).min(t.y - p.marco.y).min(p.marco.abajo() - t.abajo()).min(derecha);
        let n = self.pestanas.get(self.actual).map_or(1, |t| t.ids.len());
        let borde = if d.borde > 0 && (n > 1 || d.borde_con_una) {
            // Lo que una esquina redonda se mete en la división.
            self.px(d.borde).max(1) + self.px(d.borde_radio) * 3 / 10 + i32::from(d.borde_radio > 0)
        } else {
            0
        };
        let progreso = if p.op.progreso != "no" && p.progreso.0 != 0 { self.px(3).max(2) } else { 0 };
        let barra = if b.cuando == "nunca" { 0 } else { self.px(b.separacion) + self.px(b.ancho.max(b.ancho_encima)) };
        aire < borde.max(progreso) || derecha < barra || p.senalado.is_some() || self.destello.is_some_and(|d| d.0 == p.id)
    }

    /// La barra de lo que falta de una orden.
    fn pintar_progreso(&self, l: &mut Lienzo<'_>, i: usize) {
        let (p, tema) = (&self.paneles[i], self.app.tema);
        if p.op.progreso == "no" || p.progreso.0 == 0 {
            return;
        }
        let (estado, valor) = p.progreso;
        let color = match estado {
            2 => tema.error,
            4 => tema.tenue,
            _ => tema.acento,
        };
        let g = self.px(3).max(2);
        let ancho = if estado == 3 { p.marco.ancho } else { p.marco.ancho * i32::from(valor) / 100 };
        let y = if p.op.progreso == "arriba" { p.marco.y } else { p.marco.abajo() - g };
        l.llenar(Rect::nuevo(p.marco.x, y, ancho, g), color);
    }

    /// La barra de desplazamiento, si cambió o la división se repintó.
    fn pintar_desplazamiento(&mut self, l: &mut Lienzo<'_>, i: usize, entera: bool, solido: Option<u32>) -> Rect {
        let p = &self.paneles[i];
        let b = &p.op.barra;
        let (pasados, atras) = (p.rejilla.pasados(), p.rejilla.atras());
        let encima = self.raton.sobre_barra == Some(p.id);
        let ver = pasados > 0
            && match b.cuando.as_str() {
                "siempre" => true,
                "al_desplazar" => atras > 0,
                "al_apuntar" => encima,
                _ => false,
            };
        if b.cuando == "nunca" {
            return Rect::default();
        }
        let sep = self.px(b.separacion);
        let maximo = self.px(b.ancho.max(b.ancho_encima));
        let columna = Rect::nuevo(p.marco.derecha() - sep - maximo, p.marco.y, maximo, p.marco.alto);
        let ancho = self.px(if encima { b.ancho_encima } else { b.ancho }).max(1);
        let pista = Rect::nuevo(p.marco.derecha() - sep - ancho, p.marco.y + sep, ancho, p.marco.alto - 2 * sep);
        let filas = p.filas as usize;
        let alto = ((pista.alto as usize * filas / (pasados + filas).max(1)) as i32).max(self.px(b.alto_minimo)).min(pista.alto);
        let y = pista.y + (i64::from(pista.alto - alto) * (pasados - atras.min(pasados)) as i64 / pasados.max(1) as i64) as i32;
        let firma = mezclar_firma(mezclar_firma(u64::from(ver), y as u64), (alto as u64) << 32 | ancho as u64);
        if !entera && firma == p.barra_pintada {
            return Rect::default();
        }
        let (radio, opacidad) = (self.px(b.radio), b.opacidad);
        let pista_opacidad = if encima { b.pista_encima } else { b.pista_opacidad };
        let color = b.color.unwrap_or(self.app.tema.tenue);
        let color_pista = b.pista_color.unwrap_or(self.app.tema.tenue);
        self.paneles[i].barra_pintada = firma;
        let antes = l.recorte();
        if !entera {
            // Debajo va el marco, no solo el fondo.
            l.recortar(columna.cruzar(&antes));
            self.pintar_marco(l, i, solido);
        }
        if ver {
            if pista_opacidad > 0 {
                l.redondo(pista, radio, con_alfa(color_pista, pista_opacidad as u32 * 255 / 100));
            }
            l.redondo(Rect::nuevo(pista.x, y, ancho, alto), radio, con_alfa(color, opacidad as u32 * 255 / 100));
        }
        if !entera {
            self.pintar_progreso(l, i);
            l.recortar(antes);
        }
        columna
    }

    /// Dibuja la división `i` y devuelve lo que tocó. `solo_cursor`: nada cambió
    /// más que la opacidad del cursor.
    fn pintar_panel(&mut self, l: &mut Lienzo<'_>, i: usize, latido: u32, solo_cursor: bool) -> Rect {
        let perfil = self.paneles[i].perfil.clone();
        let ti = self.tipografia(&perfil);
        let tema = self.app.tema;
        let activa = self.activo() == self.paneles[i].id;
        let id = self.paneles[i].id;
        let destello = self.destello.filter(|d| d.0 == id).is_some();

        // Los colores de lo que no pide ninguno.
        let p = &mut self.paneles[i];
        let op = p.op.clone();
        let frente = op.apariencia.frente.unwrap_or(tema.texto);
        let fondo = op.apariencia.fondo.unwrap_or(tema.fondo);
        p.rejilla.colores(frente, fondo);
        let puesto = p.rejilla.frente_y_fondo().1;
        let solido = (puesto != fondo).then_some(puesto);
        if p.rejilla.cambiaron_colores() {
            p.vistos.clear();
        }

        // La rueda suave.
        let mut dy = 0;
        if let Some((falta, desde)) = p.suave {
            let pasado = desde.transcurrido().como_ms();
            if pasado < op.rueda_suave {
                dy = (i64::from(falta) * (op.rueda_suave - pasado) as i64 / op.rueda_suave as i64) as i32;
            } else {
                p.suave = None;
            }
        }

        // La estela del cursor.
        let en = p.rejilla.cursor().unwrap_or(p.cursor_en.0);
        if en != p.cursor_en.0 {
            let (antes, desde) = p.cursor_en;
            let salto = antes.0.abs_diff(en.0).max(antes.1.abs_diff(en.1)) as i32;
            if op.cursor.estela > 0 && activa && salto >= op.cursor.estela_umbral && desde.transcurrido().como_ms() >= op.cursor.estela_minimo {
                p.estela = Some((antes, Instante::ahora()));
            }
            p.cursor_en = (en, Instante::ahora());
        }
        let estela = p.estela.filter(|e| e.1.transcurrido().como_ms() < op.cursor.estela);
        p.estela = estela;

        let senalado = p.senalado.as_ref().map(|t| (t.desde, t.hasta, t.texto.clone()));
        let firma = [u64::from(activa), u64::from(p.campana), p.rejilla.serie_de_fotos(), u64::from(p.progreso.0) << 8 | u64::from(p.progreso.1), u64::from(destello), u64::from(self.app.foco)]
            .into_iter()
            .fold(firma_de_texto(1, if p.titulo_en.vacio() { "" } else { p.titulo() }), mezclar_firma);
        let firma = senalado.as_ref().map_or(firma, |s| firma_de_texto(mezclar_firma(firma, s.0.0 ^ u64::from(s.0.1) << 48), &s.2));
        if firma != p.firma {
            p.firma = firma;
            p.vistos.clear();
        }

        let filas = p.filas as usize;
        let arriba = p.rejilla.linea(0);
        let texto = p.texto;
        let (columnas, ch) = (p.columnas as i32, (texto.alto / p.filas as i32).max(1));
        let cw = (texto.ancho / columnas.max(1)).max(1);
        let (arriba_antes, dy_antes) = core::mem::replace(&mut p.pintado_en, (arriba, dy));
        let estela_antes = p.estela_pintada.take();
        let en_marcha = dy != 0 || dy_antes != 0;
        if (en_marcha || estela.is_some() || estela_antes.is_some()) && self.tapado(i) {
            self.paneles[i].vistos.clear();
        }

        // Lo que solo cambió de sitio se corre, sin volver a escribirlo.
        let mut sucio = Rect::default();
        let subio = arriba as i64 - arriba_antes as i64;
        let movido = subio != 0 || dy != dy_antes;
        let sube = if subio.unsigned_abs() < filas as u64 { subio as i32 * ch - (dy - dy_antes) } else { texto.alto };
        let p = &self.paneles[i];
        let con_fotos = p.rejilla.colocadas().next().is_some();
        let se_corre = movido
            && p.vistos.len() == filas
            && sube.abs() < texto.alto
            && !(en_marcha && estela_antes.is_some())
            && op.divisiones.logo.is_empty()
            && !con_fotos
            && texto.cruzar(&l.todo()) == texto
            && !self.tapado(i)
            && self.fondo_liso(&perfil, solido, false).is_some();
        // Los renglones que subieron con sus píxeles.
        let corridos = if se_corre { subio } else { 0 };
        if se_corre {
            correr(l, texto, sube);
            if sube != 0 {
                sucio = texto;
            }
            let (v, n) = (&mut self.paneles[i].vistos, subio.unsigned_abs() as usize);
            if subio > 0 {
                v.rotate_left(n);
                v[filas - n..].iter_mut().for_each(Vec::clear);
            } else {
                v.rotate_right(n);
                v[..n].iter_mut().for_each(Vec::clear);
            }
        } else if en_marcha && (movido || estela_antes.is_some()) {
            self.paneles[i].vistos.iter_mut().for_each(Vec::clear);
        }

        // (fila, columnas) que se rehacen aunque digan lo mismo.
        let mut manchas: Vec<(i64, i32, i32)> = Vec::new();
        if let Some((a, b)) = estela_antes {
            manchas.extend((a.1..=b.1).map(|f| (i64::from(f) - corridos, a.0 as i32, b.0 as i32)));
        }
        let cursor = self.cursor_de(i);
        let latido = if activa { latido } else { 255 };
        let pintado = cursor.map_or((0, 0, 0, 255), |((c, n), f)| (c, n, latido, f));
        let sobra = (self.px(op.cursor.grosor_barra) - 1).max(0) / cw;
        let p = &mut self.paneles[i];
        let antes = p.cursor_pintado;
        if pintado != antes || corridos != subio {
            // Donde estaba y donde está.
            for (c, fila) in [(antes.0, antes.1 as i64 - arriba_antes as i64 - corridos), (pintado.0, pintado.1 as i64 - arriba as i64)] {
                manchas.push((fila, c as i32, c as i32 + sobra));
            }
            p.cursor_pintado = pintado;
        }

        let solo_cursor = solo_cursor
            && !movido
            && !en_marcha
            && estela.is_none()
            && estela_antes.is_none()
            && !destello
            && senalado.is_none()
            && !p.vistos.is_empty();
        // Las formas que no son el bloque no cambian ninguna celda.
        let mismas = solo_cursor && pintado.3 != 0 && (pintado.0, pintado.1, pintado.3) == (antes.0, antes.1, antes.3);
        let enlaces = if op.enlaces.subrayar && op.enlaces.reconocer && !mismas {
            let reglas = Reglas { prefijos: &op.enlaces.prefijos, excluidos: &op.enlaces.excluidos };
            p.rejilla.a_la_vista_de(Que::Enlace, &reglas, "")
        } else {
            Vec::new()
        };

        let inactiva = !activa;
        let mut v = core::mem::take(&mut self.fondo.renglon);
        // Lo que va encima de todo obliga a rehacer la división si algo cambia.
        if (destello || senalado.is_some()) && !self.paneles[i].vistos.is_empty() {
            let cambia = !manchas.is_empty()
                || (0..filas).any(|f| {
                    self.componer(i, arriba + f as u64, &enlaces, cursor, latido, inactiva, &mut v);
                    self.paneles[i].vistos.get(f) != Some(&v)
                });
            if cambia {
                self.paneles[i].vistos.clear();
            }
        }
        let entera = self.paneles[i].vistos.is_empty();
        if entera {
            self.pintar_marco(l, i, solido);
            sucio = self.paneles[i].marco;
        }
        self.paneles[i].vistos.resize_with(filas, Vec::new);

        let (primera, ultima) = ((-dy).div_euclid(ch), (texto.alto - dy + ch - 1).div_euclid(ch));
        for f in primera..ultima {
            let Some(linea) = arriba.checked_add_signed(i64::from(f)) else { continue };
            let mancha = manchas.iter().filter(|m| m.0 == i64::from(f)).map(|m| (m.1, m.2)).reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)));
            if solo_cursor && mancha.is_none() {
                continue;
            }
            let y = texto.y + f * ch + dy;
            let fila = usize::try_from(f).ok().filter(|f| *f < filas);
            match fila.map(|f| &self.paneles[i].vistos[f]) {
                Some(visto) if mismas && !visto.is_empty() => v.clone_from(visto),
                _ => self.componer(i, linea, &enlaces, cursor, latido, inactiva, &mut v),
            }
            // El que asoma a medias se rehace siempre.
            let completa = fila.filter(|_| y >= texto.y && y + ch <= texto.abajo());
            let r = match completa {
                Some(f) => {
                    let Some((a, b)) = tramo_sucio(&self.paneles[i].vistos[f], &v, mancha) else { continue };
                    Rect::nuevo(texto.x + a * cw, y, (b - a) * cw, ch)
                }
                None => Rect::nuevo(texto.x, y, texto.ancho, ch).cruzar(&texto),
            };
            if r.vacio() {
                continue;
            }
            let antes = l.recortar(r);
            if !entera {
                self.pintar_fondo(l, r, &perfil, solido, false);
            }
            for (col, c) in v.iter().enumerate() {
                if c.fondo != 0 {
                    l.llenar(Rect::nuevo(texto.x + col as i32 * cw, y, cw, ch), c.fondo);
                }
            }
            self.pintar_logo(l, i);
            self.pintar_fotos(l, i, arriba, dy, false);
            let en_cursor = cursor.filter(|c| c.0.1 == linea).map(|c| c.0.0 as usize);
            self.tipografias[ti].1.renglon(l, texto.x, y, &v, en_cursor);
            // Las formas que no son el bloque van sobre el texto.
            if let Some(((col, n), forma)) = cursor
                && n == linea
                && forma != 0
            {
                let color = con_alfa(self.color_cursor(i), latido);
                let x = texto.x + col as i32 * cw;
                let e = self.app.tema.escala.clamp(1, 4) as i32;
                match forma {
                    1 => {
                        let g = self.px(op.cursor.grosor_subrayado).max(1);
                        l.llenar(Rect::nuevo(x, y + ch - g, cw, g), color);
                    }
                    2 => l.llenar(Rect::nuevo(x, y, self.px(op.cursor.grosor_barra).max(1), ch), color),
                    _ => l.marco(Rect::nuevo(x, y, cw, ch), 0, e, color),
                }
            }
            self.pintar_fotos(l, i, arriba, dy, true);
            l.recortar(antes);
            if let Some(f) = fila {
                let visto = &mut self.paneles[i].vistos[f];
                visto.clear();
                if completa.is_some() {
                    visto.extend_from_slice(&v);
                }
            }
            sucio = sucio.unir(&r);
        }
        self.fondo.renglon = v;

        sucio = sucio.unir(&self.pintar_desplazamiento(l, i, entera, solido));

        if let Some((de, desde)) = estela {
            // De donde estaba hacia donde está, cada vez más corta.
            let avance = (desde.transcurrido().como_ms() * 256 / op.cursor.estela.max(1)).min(256) as i32;
            let destino = self.paneles[i].cursor_en.0;
            let color = op.cursor.estela_color.unwrap_or_else(|| self.color_cursor(i));
            let punto = |a: u32, b: u32, paso: i32| (a as i32 * 256 + (b as i32 - a as i32) * paso) / 256;
            let antes = l.recortar(texto);
            for k in 0..24 {
                let paso = avance + (256 - avance) * k / 24;
                let x = texto.x + punto(de.0, destino.0, paso) * cw;
                let y = texto.y + punto(de.1, destino.1, paso) * ch;
                l.llenar(Rect::nuevo(x, y, cw, ch), con_alfa(color, 20 + 5 * k as u32));
            }
            l.recortar(antes);
            let a = (de.0.min(destino.0), de.1.min(destino.1));
            let b = (de.0.max(destino.0), de.1.max(destino.1));
            self.paneles[i].estela_pintada = Some((a, b));
            let (ancho, alto) = ((b.0 - a.0 + 1) as i32 * cw, (b.1 - a.1 + 1) as i32 * ch);
            sucio = sucio.unir(&Rect::nuevo(texto.x + a.0 as i32 * cw, texto.y + a.1 as i32 * ch, ancho, alto).cruzar(&texto));
        }
        if entera {
            self.pintar_progreso(l, i);
            let p = &self.paneles[i];
            if destello {
                let color = op.campana.color.unwrap_or(tema.acento);
                l.llenar(p.marco, con_alfa(color, 90));
            }
            if let Some((_, _, destino)) = &senalado
                && op.enlaces.mostrar_destino
            {
                let h = self.tipografias[ti].1.metrica.alto;
                let marco = p.marco;
                let ancho = self.ancho_de_texto(destino).min(marco.ancho);
                let r = Rect::nuevo(marco.x, marco.abajo() - h, ancho, h);
                l.llenar(r, tema.realce);
                let antes = l.recortar(r);
                self.escribir(l, r.x, r.y, destino, tema.texto, 0);
                l.recortar(antes);
            }
        }
        sucio
    }

    /// Un recuadro con sus renglones; el de `elegido` va resaltado.
    fn pintar_cuadro(&mut self, l: &mut Lienzo<'_>, renglones: &[String], elegido: Option<usize>, abajo: bool) {
        let tema = self.app.tema;
        let i = self.tipografia("");
        let m = self.tipografias[i].1.metrica;
        let ancho = renglones.iter().map(|r| self.ancho_de_texto(r)).max().unwrap_or(0) + 2 * m.ancho;
        let ancho = ancho.min(l.ancho);
        let alto = (renglones.len() as i32 * m.alto + m.alto / 2).min(l.alto);
        let y = if abajo { l.alto - alto } else { (l.alto - alto) / 2 };
        let r = Rect::nuevo((l.ancho - ancho) / 2, y, ancho, alto);
        l.poner(r, tema.fondo | 0xff00_0000);
        l.marco(r, 0, m.escala, tema.acento);
        let antes = l.recortar(r);
        for (n, texto) in renglones.iter().enumerate() {
            let y = r.y + m.alto / 4 + n as i32 * m.alto;
            if elegido == Some(n) {
                l.llenar(Rect::nuevo(r.x + m.escala, y, r.ancho - 2 * m.escala, m.alto), tema.realce);
            }
            self.escribir(l, r.x + m.ancho, y, texto, tema.texto, 0);
        }
        l.recortar(antes);
    }

    fn pintar_modal(&mut self, l: &mut Lienzo<'_>) {
        let Some(modal) = self.modal.take() else { return };
        match &modal {
            Modal::Confirmar { pregunta, .. } | Modal::Pegar { pregunta, .. } => {
                self.pintar_cuadro(l, &[pregunta.clone(), String::from("s = sí    n = no")], None, false);
            }
            Modal::Linea { rotulo, texto, .. } => self.pintar_cuadro(l, &[format!("{}: {}_", rotulo, texto)], None, true),
            Modal::Etiquetas { tecleado, items, .. } => {
                let tema = self.app.tema;
                let i = self.tipografia("");
                let m = self.tipografias[i].1.metrica;
                for x in items {
                    let ancho = self.ancho_de_texto(&x.letras);
                    let r = Rect::nuevo(x.donde.x, x.donde.y, ancho, m.alto);
                    l.llenar(r, tema.acento);
                    self.escribir(l, r.x, r.y, &x.letras, tema.fondo, adorno::NEGRITA);
                    let hecho = x.letras.len().min(tecleado.len());
                    if hecho > 0 {
                        pintar_linea(l, r.x, r.abajo() - m.grosor, hecho as i32 * m.ancho, m.grosor, trazo::RECTO, tema.fondo, false, false);
                    }
                }
            }
            Modal::Paleta { filtro, elegida } => {
                let visibles = 12usize;
                let desde = elegida.saturating_sub(visibles - 1);
                let mut renglones = alloc::vec![format!("> {}_", filtro)];
                renglones.extend(filtradas(filtro).skip(desde).take(visibles).map(String::from));
                self.pintar_cuadro(l, &renglones, Some(elegida - desde + 1), false);
            }
            Modal::Redimensionar => {
                let s = String::from("Redimensionar: flechas o w n t s; r restablece; q o Escape terminan");
                self.pintar_cuadro(l, &[s], None, true);
            }
        }
        self.modal = Some(modal);
    }

    /// `solo_cursor`: nada cambió más que la opacidad del cursor.
    pub(super) fn dibujar(&mut self, solo_cursor: bool) {
        let (ancho, alto) = (self.app.v.ancho.clamp(1, 8192), self.app.v.alto.clamp(1, 8192));
        if self.lamina.as_ref().is_none_or(|s| (s.ancho, s.alto) != (ancho, alto)) {
            self.lamina = None;
            match Lamina::nueva(ancho, alto) {
                Ok(s) => self.lamina = Some(s),
                Err(e) => {
                    nv::eprintln!("terminal: sin memoria para la ventana: {}", e.nombre());
                    return;
                }
            }
            self.repintar = true;
        }
        // La lámina sale de `self` mientras se pinta en ella.
        let Some(mut lamina) = self.lamina.take() else { return };
        let entera = core::mem::take(&mut self.repintar) || self.modal.is_some();
        let solo_cursor = solo_cursor && !entera;
        self.latido = self.latido_de_ahora();
        let mut sucio = Rect::default();
        if let Some(mut l) = Lienzo::nuevo(lamina.pixeles(), ancho, alto, ancho as usize) {
            if entera {
                self.pintar_fondo(&mut l, Rect::nuevo(0, 0, ancho as i32, alto as i32), "", None, true);
                sucio = l.todo();
                for p in &mut self.paneles {
                    p.vistos.clear();
                }
            }
            let ids: Vec<u32> = self.pestanas.get(self.actual).map_or_else(Vec::new, |t| t.ids.clone());
            for id in ids {
                let Some(i) = self.indice(id) else { continue };
                if solo_cursor && id != self.activo() {
                    continue;
                }
                if !self.paneles[i].marco.vacio() {
                    sucio = sucio.unir(&self.pintar_panel(&mut l, i, self.latido, solo_cursor));
                }
                let p = &self.paneles[i];
                if p.suave.is_some() || p.estela.is_some() {
                    self.sucia = true;
                }
            }
            if !solo_cursor {
                sucio = sucio.unir(&self.pintar_barra(&mut l, entera));
            }
            self.pintar_modal(&mut l);
        }
        if let Err(f) = lamina.presentar(&self.app.esc, &self.app.v, sucio) {
            nv::eprintln!("terminal: el escritorio no presentó la ventana: {}", f);
        }
        self.lamina = Some(lamina);
    }
}
