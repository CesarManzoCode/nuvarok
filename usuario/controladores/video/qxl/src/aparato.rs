//! El BAR 0 (memoria: imágenes, órdenes y, al final, la cabecera de anillos), el
//! BAR 2 (ROM con lo que el aparato es) y el BAR 3 (puertos de órdenes).

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::buses::acpi::PuertosEs;
use controlador::familias::video::{Encendida, EstadoConector, Formato, Modo, Reanudacion};
use controlador::pci::{Registros, dma};
use controlador::{Causa, Con, Fallo, espera};
use nv::interfaz::CLON_REBANADA;
use video_marco::{Bloque, Chip, Imagen, Mapeada, Vram, conector_virtual, modos_virtuales};

// ROM (BAR 2).
const ROM_MAGIA: usize = 0;
const ROM_TAMANO_PRIMARIA: usize = 40;
const ROM_CABECERA_RAM: usize = 44;
const ROM_RELOJ: usize = 48;
/// Bytes sueltos: primera ranura, bits de generación y de ranura, generación.
const ROM_RANURAS: usize = 64;
const MAGIA_ROM: u32 = u32::from_le_bytes(*b"QXRO");
const MAGIA_RAM: u32 = u32::from_le_bytes(*b"QXRA");

// Cabecera de RAM, al final del BAR 0 (`struct qxl_ram_header`, sin relleno).
const RAM_MAGIA: usize = 0;
const RAM_PENDIENTES: usize = 4;
const RAM_MASCARA: usize = 8;
/// Anillo: cuántos, productor, avisar en, consumidor, avisar en.
const ORDENES: usize = 4108;
const ORDENES_LUGARES: usize = 4128;
const LIBERADOS: usize = 5172;
const LIBERADOS_LUGARES: usize = 5192;
const RANURA_MEMORIA: usize = 5276;
const CREAR: usize = 5292;
const LARGO_CABECERA: usize = 5348;
const ORDENES_CUANTAS: u32 = 32;
const LIBERADOS_CUANTOS: u32 = 8;

/// Interrupción pendiente: terminó una orden asíncrona.
const HECHO_IO: u32 = 1 << 2;
const HAY_ERROR: u32 = 1 << 3;

// Puertos (BAR 3): el desplazamiento es la orden.
const IO_AVISAR_ORDEN: u16 = 0;
const IO_SIN_MEMORIA: u16 = 4;
const IO_REINICIAR: u16 = 5;
const IO_RANURA_ASINCRONA: u16 = 17;
const IO_CREAR_PRIMARIA: u16 = 18;
const IO_DESTRUIR_PRIMARIA: u16 = 19;
const IO_SOLTAR: u16 = 23;

/// Las órdenes asíncronas existen desde la revisión 3.
const REVISION_MINIMA: u8 = 3;

const CMD_DIBUJO: u32 = 1;
const FORMATO_XRGB: u32 = 32;
const DIBUJO_COPIA: u8 = 3;
const EFECTO_OPACO: u8 = 1;
const OPERACION_PONER: u16 = 1 << 3;
/// Imagen de mapa de bits de 32 bits, con la primera línea arriba.
const MAPA_32: u8 = 8;
const DE_ARRIBA: u8 = 1 << 2;

/// Cada dibujo en vuelo: la orden y la imagen de origen.
const HUECOS: usize = 4;
const HUECO: usize = 1024;
const HUECO_IMAGEN: usize = 512;
/// La cabecera de trozo va justo antes de los píxeles de cada búfer.
const CABECERA_TROZO: u64 = 20;
const PAGINA: u64 = 4096;

const PLAZO_US: u64 = 1_000_000;

struct Primaria {
    bloque: Bloque,
    ancho: u32,
    alto: u32,
}

pub struct Qxl {
    aparato: nv::Aparato,
    puertos: Box<dyn PuertosEs>,
    rom: Registros,
    ram: Registros,
    vram: Vram,
    /// Dónde empieza el BAR 0 en la memoria de la máquina.
    base: u64,
    bits_altos: u64,
    ranura: u8,
    /// Las órdenes de dibujo y sus imágenes.
    ordenes: Bloque,
    ocupados: [bool; HUECOS],
    primaria: Option<Primaria>,
    /// La ranura de memoria está puesta (un reinicio la borra).
    con_ranura: bool,
    revision: u8,
}

impl Qxl {
    pub fn nuevo(aparato: nv::Aparato) -> Result<Qxl, Fallo> {
        let (_, _, revision) = video_marco::identidad_pci(&aparato)?;
        video_marco::habilitar_memoria(&aparato)?;
        if revision < REVISION_MINIMA {
            return Err(Fallo::nuevo(Causa::NoSoportado, format!("QXL revisión {}: hace falta la {} o posterior", revision, REVISION_MINIMA)));
        }
        let rom = Registros::bar(&aparato, 2, 0x100)?;
        if rom.leer32(ROM_MAGIA) != MAGIA_ROM {
            return Err(Fallo::protocolo(format!("la ROM QXL empieza con {:#010x}", rom.leer32(ROM_MAGIA))));
        }
        let puertos = comun_buses::puertos::de_bar(&aparato, 3, 0x20)?;
        let cabecera = rom.leer32(ROM_CABECERA_RAM) as usize;
        let (memoria, tamano) = aparato.bar(0).con("AparatoBar(0)")?;
        let memoria = memoria.ok_or_else(|| Fallo::protocolo("el BAR 0 no es de memoria"))?;
        if cabecera % 4 != 0 || cabecera.checked_add(LARGO_CABECERA).is_none_or(|f| f as u64 > tamano) {
            return Err(Fallo::protocolo(format!("la cabecera de RAM en {:#x} no cabe en {:#x} bytes", cabecera, tamano)));
        }
        let ram = Registros::desde(memoria, cabecera, LARGO_CABECERA)?;
        if ram.leer32(RAM_MAGIA) != MAGIA_RAM {
            return Err(Fallo::protocolo(format!("la cabecera de RAM empieza con {:#010x}", ram.leer32(RAM_MAGIA))));
        }
        let bajo = aparato.config_leer(0x10, 4).con("AparatoConfigLeer(BAR 0)")?;
        let alto = if bajo & 0x6 == 0x4 { aparato.config_leer(0x14, 4).con("AparatoConfigLeer(BAR 0 alto)")? } else { 0 };
        let base = (alto << 32) | (bajo & !0xf);
        // Lo del principio es la pantalla VGA del firmware.
        let mut vram = Vram::de_bar(&aparato, 0, cabecera as u64, u64::from(rom.leer32(ROM_TAMANO_PRIMARIA)))?;
        let ordenes = vram.reservar((HUECOS * HUECO) as u64)?;
        let mut q = Qxl {
            aparato,
            puertos,
            rom,
            ram,
            vram,
            base,
            bits_altos: 0,
            ranura: 0,
            ordenes,
            ocupados: [false; HUECOS],
            primaria: None,
            con_ranura: false,
            revision,
        };
        let ranuras = q.rom.leer32(ROM_RANURAS);
        let (primera, bits_gen, bits_ranura) = (ranuras as u8, (ranuras >> 16) as u8, (ranuras >> 24) as u8);
        if bits_gen == 0 || bits_ranura == 0 || u32::from(bits_gen) + u32::from(bits_ranura) > 32 {
            return Err(Fallo::protocolo(format!("ranuras de memoria imposibles: {:#010x}", ranuras)));
        }
        q.ranura = primera;
        // La generación se lee después de poner la ranura.
        q.bits_altos = u64::from(primera) << bits_gen;
        q.ram.escribir32(RAM_MASCARA, 0);
        Ok(q)
    }

    fn salida(&self, puerto: u16, valor: u8) -> Result<(), Fallo> {
        self.puertos.escribir8(puerto, valor)
    }

    /// Manda una orden asíncrona y espera a que el aparato diga que terminó.
    fn asincrona(&self, puerto: u16, valor: u8, que: &str) -> Result<(), Fallo> {
        self.ram.escribir32(RAM_PENDIENTES, 0);
        dma::barrera();
        self.salida(puerto, valor)?;
        let mut visto = 0;
        if !espera::hasta(PLAZO_US, || {
            visto = self.ram.leer32(RAM_PENDIENTES);
            visto & (HECHO_IO | HAY_ERROR) != 0
        }) {
            return Err(Fallo::plazo(&format!("QXL: {}", que)));
        }
        if visto & HAY_ERROR != 0 {
            return Err(Fallo::protocolo(format!("QXL: {}: el aparato entró en error (pendientes {:#x})", que, visto)));
        }
        self.ram.escribir32(RAM_PENDIENTES, 0);
        Ok(())
    }

    /// Pone la ranura que cubre el BAR 0 hasta la cabecera.
    fn poner_ranura(&mut self) -> Result<(), Fallo> {
        if self.con_ranura {
            return Ok(());
        }
        let fin = self.base + u64::from(self.rom.leer32(ROM_CABECERA_RAM));
        self.ram.escribir64_partido(RANURA_MEMORIA, self.base);
        self.ram.escribir64_partido(RANURA_MEMORIA + 8, fin);
        dma::publicar();
        self.asincrona(IO_RANURA_ASINCRONA, self.ranura, "poner la ranura de memoria")?;
        let ranuras = self.rom.leer32(ROM_RANURAS);
        let (bits_gen, bits_ranura) = ((ranuras >> 16) as u8, (ranuras >> 24) as u8);
        let generacion = u64::from(self.rom.leer8(ROM_RANURAS + 4));
        let altos = (u64::from(self.ranura) << bits_gen) | generacion;
        self.bits_altos = altos << (64 - u32::from(bits_gen) - u32::from(bits_ranura));
        self.con_ranura = true;
        Ok(())
    }

    /// La dirección con que el aparato nombra el byte `desde` del BAR 0.
    fn fisica(&self, desde: u64) -> u64 {
        self.bits_altos | desde
    }

    fn destruir_primaria(&mut self) -> Result<(), Fallo> {
        if let Some(p) = self.primaria.take() {
            self.asincrona(IO_DESTRUIR_PRIMARIA, 0, "destruir la primaria")?;
            // El anfitrión suelta lo que dibujaba en ella.
            self.ocupados = [false; HUECOS];
            self.vram.soltar_bloque(&p.bloque);
        }
        Ok(())
    }

    /// Recoge los dibujos que el aparato ya soltó.
    fn recoger(&mut self) {
        let mut vueltas = 0;
        loop {
            let (productor, consumidor) = (self.ram.leer32(LIBERADOS + 4), self.ram.leer32(LIBERADOS + 12));
            if productor == consumidor || vueltas >= LIBERADOS_CUANTOS {
                return;
            }
            dma::recoger();
            let lugar = LIBERADOS_LUGARES + (consumidor % LIBERADOS_CUANTOS) as usize * 8;
            let mut id = self.ram.leer64_partido(lugar);
            // Una cadena: cada orden soltada dice cuál sigue en sus primeros 8 bytes.
            for _ in 0..HUECOS {
                if id == 0 || id > HUECOS as u64 {
                    break;
                }
                let n = id as usize - 1;
                self.ocupados[n] = false;
                let mut sigue = [0u8; 8];
                self.ordenes.mapa.leer(n * HUECO, &mut sigue);
                id = u64::from_le_bytes(sigue);
            }
            self.ram.escribir32(LIBERADOS + 12, consumidor.wrapping_add(1));
            self.ram.escribir32(LIBERADOS + 8, consumidor.wrapping_add(2));
            vueltas += 1;
        }
    }

    fn hueco(&mut self) -> Option<usize> {
        self.recoger();
        if let Some(n) = self.ocupados.iter().position(|o| !o) {
            return Some(n);
        }
        // El anfitrión guarda los dibujos hasta que se le pide soltarlos.
        let _ = self.salida(IO_SIN_MEMORIA, 0);
        let _ = self.salida(IO_SOLTAR, 0);
        espera::hasta(5_000, || {
            self.recoger();
            self.ocupados.iter().any(|o| !o)
        });
        self.ocupados.iter().position(|o| !o)
    }

    /// Manda copiar la imagen entera a la primaria. Sin hueco libre, el cuadro
    /// se salta: el siguiente repaso lo manda.
    fn copiar(&mut self, imagen: &Imagen) -> Result<(), Fallo> {
        let Some((ancho, alto)) = self.primaria.as_ref().map(|p| (p.ancho.min(imagen.ancho), p.alto.min(imagen.alto))) else {
            return Ok(());
        };
        let datos = imagen.vram.ok_or_else(|| Fallo::nuevo(Causa::Argumento, "la imagen no está en la memoria de video"))?;
        let trozo = datos.checked_sub(CABECERA_TROZO).ok_or_else(|| Fallo::protocolo("imagen sin cabecera de trozo"))?;
        let pendientes = self.ram.leer32(RAM_PENDIENTES);
        if pendientes & HAY_ERROR != 0 {
            return Err(Fallo::protocolo(format!("QXL: el aparato está en error (pendientes {:#x})", pendientes)));
        }
        let (productor, consumidor) = (self.ram.leer32(ORDENES + 4), self.ram.leer32(ORDENES + 12));
        if productor.wrapping_sub(consumidor) >= ORDENES_CUANTAS {
            return Ok(());
        }
        let Some(n) = self.hueco() else { return Ok(()) };
        let Some(base_orden) = self.ordenes.vram else { return Err(Fallo::protocolo("sin memoria para las órdenes")) };
        let en = base_orden + (n * HUECO) as u64;

        // La cabecera de trozo delante de los píxeles (página propia del búfer).
        let mut t = [0u8; CABECERA_TROZO as usize];
        t[..4].copy_from_slice(&imagen.paso.saturating_mul(imagen.alto).to_le_bytes());
        // Se mapea la página de antes de los píxeles.
        let pagina = Mapeada::nueva(self.vram.memoria(), datos - PAGINA, PAGINA as usize)?;
        pagina.escribir((PAGINA - CABECERA_TROZO) as usize, &t);

        let mut i = [0u8; 48];
        i[10..14].copy_from_slice(&ancho.to_le_bytes());
        i[14..18].copy_from_slice(&alto.to_le_bytes());
        i[18] = MAPA_32;
        i[19] = DE_ARRIBA;
        i[20..24].copy_from_slice(&ancho.to_le_bytes());
        i[24..28].copy_from_slice(&alto.to_le_bytes());
        i[28..32].copy_from_slice(&imagen.paso.to_le_bytes());
        i[40..48].copy_from_slice(&self.fisica(trozo).to_le_bytes());
        self.ordenes.mapa.escribir(n * HUECO + HUECO_IMAGEN, &i);

        let mut d = [0u8; 167];
        let mut poner = |en: usize, v: &[u8]| {
            if let Some(a) = d.get_mut(en..en + v.len()) {
                a.copy_from_slice(v);
            }
        };
        poner(0, &(n as u64 + 1).to_le_bytes());
        poner(12, &[EFECTO_OPACO, DIBUJO_COPIA]);
        // Rectángulos: arriba, izquierda, abajo, derecha.
        let rect = [0u32, 0, alto, ancho];
        for (k, v) in rect.iter().enumerate() {
            poner(31 + k * 4, &v.to_le_bytes());
            poner(131 + k * 4, &v.to_le_bytes());
        }
        poner(59, &self.rom.leer32(ROM_RELOJ).to_le_bytes());
        // No depende de otras superficies.
        for k in 0..3 {
            poner(63 + k * 4, &(-1i32).to_le_bytes());
        }
        poner(123, &self.fisica(en + HUECO_IMAGEN as u64).to_le_bytes());
        poner(147, &OPERACION_PONER.to_le_bytes());
        self.ordenes.mapa.escribir(n * HUECO, &d);

        let lugar = ORDENES_LUGARES + (productor % ORDENES_CUANTAS) as usize * 16;
        self.ram.escribir64_partido(lugar, self.fisica(en));
        self.ram.escribir32(lugar + 8, CMD_DIBUJO);
        self.ram.escribir32(lugar + 12, 0);
        dma::publicar();
        self.ocupados[n] = true;
        self.ram.escribir32(ORDENES + 4, productor.wrapping_add(1));
        dma::barrera();
        self.salida(IO_AVISAR_ORDEN, 0)
    }

    fn exigir(conector: u32) -> Result<(), Fallo> {
        if conector == 0 { Ok(()) } else { Err(Fallo::nuevo(Causa::Argumento, format!("no hay un conector {}", conector))) }
    }

    fn reiniciar_aparato(&mut self) -> Result<(), Fallo> {
        // Vuelve al modo VGA y olvida ranuras, superficies y órdenes.
        self.salida(IO_REINICIAR, 0)?;
        self.con_ranura = false;
        self.ocupados = [false; HUECOS];
        if let Some(p) = self.primaria.take() {
            self.vram.soltar_bloque(&p.bloque);
        }
        self.ram.escribir32(RAM_MASCARA, 0);
        Ok(())
    }
}

impl Chip for Qxl {
    fn nombre(&self) -> String {
        format!("QXL revisión {}", self.revision)
    }

    fn describir(&self, texto: &mut String) {
        texto.push_str(&format!(
            "BAR 0 en {:#x}; primaria máxima {} bytes; {}\n",
            self.base,
            self.rom.leer32(ROM_TAMANO_PRIMARIA),
            match &self.primaria {
                Some(p) => format!("modo {}×{}", p.ancho, p.alto),
                None => String::from("en modo VGA"),
            }
        ));
    }

    fn reservar(&mut self, _forma: Option<(u32, u32, u32, Formato)>, bytes: u64) -> Result<Bloque, Fallo> {
        // Una página delante para la cabecera de trozo que el cliente no ve.
        let entero = self.vram.reservar(bytes.saturating_add(PAGINA))?;
        let Some(desde) = entero.vram else { return Err(Fallo::protocolo("búfer fuera de la memoria de video")) };
        let largo = entero.largo - PAGINA;
        let parte = || -> Result<Bloque, Fallo> {
            let memoria = self.vram.memoria().clonar(CLON_REBANADA, desde + PAGINA, largo).con("MemoriaClonar")?;
            let mapa = Mapeada::nueva(self.vram.memoria(), desde + PAGINA, largo as usize)?;
            Ok(Bloque { memoria, mapa, largo, vram: Some(desde + PAGINA), propio: 0 })
        };
        parte().inspect_err(|_| self.vram.soltar(desde, entero.largo))
    }

    fn soltar(&mut self, bloque: &Bloque) {
        if let Some(desde) = bloque.vram {
            self.vram.soltar(desde.saturating_sub(PAGINA), bloque.largo.saturating_add(PAGINA));
        }
    }

    fn vram(&self) -> Option<&Vram> {
        Some(&self.vram)
    }

    fn formatos(&self) -> Vec<Formato> {
        alloc::vec![Formato::Xrgb8888, Formato::Argb8888]
    }

    fn conectores(&mut self) -> Result<Vec<EstadoConector>, Fallo> {
        Ok(alloc::vec![conector_virtual(0, true)])
    }

    fn modos(&mut self, conector: u32) -> Result<Option<Vec<Modo>>, Fallo> {
        Qxl::exigir(conector)?;
        Ok(Some(modos_virtuales((8192, 8192), u64::from(self.rom.leer32(ROM_TAMANO_PRIMARIA)), Some((1024, 768)))))
    }

    /// En modo VGA el aparato no dice qué muestra.
    fn firmware(&self) -> Vec<Encendida> {
        Vec::new()
    }

    fn comprobar(&self, conector: u32, modo: &Modo, imagen: &Imagen) -> Result<(), Fallo> {
        Qxl::exigir(conector)?;
        let bytes = u64::from(modo.ancho) * u64::from(modo.alto) * 4;
        if bytes == 0 || bytes > u64::from(self.rom.leer32(ROM_TAMANO_PRIMARIA)) || imagen.paso % 4 != 0 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el modo {}×{} no cabe en la primaria", modo.ancho, modo.alto)));
        }
        Ok(())
    }

    fn encender(&mut self, conector: u32, modo: &Modo, imagen: &Imagen) -> Result<(), Fallo> {
        self.comprobar(conector, modo, imagen)?;
        self.poner_ranura()?;
        self.destruir_primaria()?;
        let bloque = self.vram.reservar(u64::from(modo.ancho) * u64::from(modo.alto) * 4)?;
        let Some(desde) = bloque.vram else { return Err(Fallo::protocolo("primaria fuera de la memoria de video")) };
        // ancho, alto, paso, formato, posición, ratón, banderas, tipo, memoria.
        for (k, v) in [modo.ancho, modo.alto, modo.ancho * 4, FORMATO_XRGB, 0, 0, 0, 0].iter().enumerate() {
            self.ram.escribir32(CREAR + k * 4, *v);
        }
        self.ram.escribir64_partido(CREAR + 32, self.fisica(desde));
        dma::publicar();
        if let Err(f) = self.asincrona(IO_CREAR_PRIMARIA, 0, "crear la primaria") {
            self.vram.soltar_bloque(&bloque);
            return Err(f);
        }
        self.primaria = Some(Primaria { bloque, ancho: modo.ancho, alto: modo.alto });
        self.copiar(imagen)
    }

    fn mostrar(&mut self, conector: u32, imagen: &Imagen) -> Result<(), Fallo> {
        Qxl::exigir(conector)?;
        self.copiar(imagen)
    }

    fn apagar(&mut self, conector: u32) -> Result<(), Fallo> {
        Qxl::exigir(conector)?;
        self.destruir_primaria()
    }

    fn necesita_repaso(&self) -> bool {
        true
    }

    fn repasar(&mut self, _conector: u32, imagen: &Imagen) -> Result<(), Fallo> {
        self.copiar(imagen)
    }

    fn restaurar(&mut self) -> Vec<Fallo> {
        self.reiniciar_aparato().err().into_iter().collect()
    }

    fn ausente(&self) -> bool {
        self.ram.ausente(RAM_MAGIA)
    }

    fn suspender(&mut self) -> Vec<String> {
        match self.reiniciar_aparato() {
            Ok(()) => Vec::new(),
            Err(f) => alloc::vec![format!("FALLO al dejar la QXL en modo VGA: {}", f)],
        }
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        video_marco::habilitar_memoria(&self.aparato)?;
        if self.ram.leer32(RAM_MAGIA) != MAGIA_RAM {
            return Err(Fallo::protocolo(format!("tras despertar, la cabecera de RAM empieza con {:#010x}", self.ram.leer32(RAM_MAGIA))));
        }
        self.con_ranura = false;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("la QXL se volverá a programar")] })
    }
}
