//! Debian: `InRelease` firmado → `Packages` → los paquetes esenciales,
//! requeridos y apt con sus dependencias. Se desempaquetan aquí y la segunda
//! etapa (registrarlos y configurarlos) la hace su `dpkg` al estrenar.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::{Dentro, Obra, desempaquetar};
use crate::arbol::{Arbol, DeArchivo};
use crate::catalogo::Archivo;
use crate::fuentes::{Compresion, Flujo, R, ar, descomprimir, tar, verificar_en_claro};
use crate::web::ahora;

const MAX_INDICE: u64 = 128 * 1024 * 1024;
const MAX_PAQUETE: u64 = 1024 * 1024 * 1024;
const MAX_RENGLON: usize = 1024 * 1024;
const ARCHIVOS_APT: &str = "var/cache/apt/archives";
const ESTRENAR: &str = "var/lib/nuvarok/estrenar.sh";

/// La segunda etapa. Se puede repetir entera si se corta.
const GUION: &str = "#!/bin/sh
# Segunda etapa de la instalación de Debian, puesta por Nuvarok.
set -e
export DEBIAN_FRONTEND=noninteractive DEBCONF_NONINTERACTIVE_SEEN=true LC_ALL=C.UTF-8
export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin
ldconfig
cd /var/cache/apt/archives
if ls ./*.deb >/dev/null 2>&1; then
    dpkg --force-depends --install base-passwd_*.deb
    dpkg --force-depends --install base-files_*.deb dpkg_*.deb
    dpkg --force-depends --install libc6_*.deb
    dpkg --force-depends --unpack ./*.deb
fi
dpkg --force-depends --force-configure-any --configure -a
apt-get clean
";

#[derive(Default)]
struct Paquete {
    necesario: bool,
    /// Cada dependencia, con sus alternativas.
    depende: Vec<Vec<String>>,
    provee: Vec<String>,
    archivo: String,
    tamano: u64,
    sha256: String,
}

/// Los nombres de una lista como `a (>= 1) | b:any, c`.
fn dependencias(texto: &str) -> impl Iterator<Item = Vec<String>> + '_ {
    texto.split(',').filter_map(|d| {
        let alternativas: Vec<String> = d
            .split('|')
            .filter_map(|a| a.split_whitespace().next())
            .map(|n| String::from(n.split(':').next().unwrap_or(n)))
            .collect();
        (!alternativas.is_empty()).then_some(alternativas)
    })
}

/// El índice `Packages`, párrafo a párrafo.
fn leer_indice(flujo: &mut dyn Flujo, seguir: &dyn Fn() -> R<()>) -> R<BTreeMap<String, Paquete>> {
    let mut todos = BTreeMap::new();
    let (mut nombre, mut p) = (String::new(), Paquete::default());
    let mut trozo = vec![0u8; 128 * 1024];
    let mut renglon: Vec<u8> = Vec::new();
    let mut leido = 0u64;
    loop {
        seguir()?;
        let n = flujo.leer(&mut trozo)?;
        leido = leido.saturating_add(n as u64);
        if leido > MAX_INDICE * 4 {
            return Err(String::from("el índice de paquetes es demasiado grande"));
        }
        // Al final, dos saltos cierran el último párrafo.
        let datos: &[u8] = if n == 0 { b"\n\n" } else { &trozo[..n] };
        for &b in datos {
            if b != b'\n' {
                if renglon.len() < MAX_RENGLON {
                    renglon.push(b);
                }
                continue;
            }
            if renglon.is_empty() {
                if !nombre.is_empty() {
                    todos.entry(core::mem::take(&mut nombre)).or_insert(core::mem::take(&mut p));
                }
                p = Paquete::default();
                continue;
            }
            let texto = String::from_utf8_lossy(&renglon);
            if let Some((campo, valor)) = texto.split_once(':') {
                let valor = valor.trim();
                match campo {
                    "Package" => nombre = String::from(valor),
                    "Priority" => p.necesario |= valor == "required",
                    "Essential" => p.necesario |= valor == "yes",
                    "Depends" | "Pre-Depends" => p.depende.extend(dependencias(valor)),
                    "Provides" => p.provee.extend(dependencias(valor).flatten()),
                    "Filename" => p.archivo = String::from(valor),
                    "Size" => p.tamano = valor.parse().unwrap_or(0),
                    "SHA256" => p.sha256 = String::from(valor),
                    _ => {}
                }
            }
            renglon.clear();
        }
        if n == 0 {
            return Ok(todos);
        }
    }
}

/// Los paquetes pedidos y necesarios con todo lo que piden, en orden de nombre.
fn resolver<'a>(todos: &'a BTreeMap<String, Paquete>, pedidos: &[&'a str]) -> R<BTreeSet<&'a str>> {
    let mut proveedor: BTreeMap<&str, &str> = BTreeMap::new();
    for (nombre, p) in todos {
        for v in &p.provee {
            proveedor.entry(v).or_insert(nombre);
        }
    }
    let mut pendientes: Vec<&str> =
        todos.iter().filter(|(_, p)| p.necesario).map(|(n, _)| n.as_str()).chain(pedidos.iter().copied()).collect();
    let mut elegidos = BTreeSet::new();
    while let Some(nombre) = pendientes.pop() {
        let p = todos.get(nombre).ok_or_else(|| format!("el índice no trae el paquete «{}»", nombre))?;
        if !elegidos.insert(nombre) {
            continue;
        }
        for alternativas in &p.depende {
            // Ya está cubierta si alguna (o quien la provee) está elegida.
            let cubierta = alternativas.iter().any(|a| {
                elegidos.contains(a.as_str())
                    || pendientes.contains(&a.as_str())
                    || proveedor.get(a.as_str()).is_some_and(|q| elegidos.contains(q))
            });
            if cubierta {
                continue;
            }
            let elegida = alternativas
                .iter()
                .find_map(|a| todos.get_key_value(a.as_str()).map(|(n, _)| n.as_str()))
                .or_else(|| alternativas.iter().find_map(|a| proveedor.get(a.as_str()).copied()))
                .ok_or_else(|| format!("«{}» pide «{}», que no está en el índice", nombre, alternativas.join(" | ")))?;
            pendientes.push(elegida);
        }
    }
    Ok(elegidos)
}

/// Tamaño y SHA-256 de `ruta` en la lista firmada.
fn en_release<'a>(release: &'a str, ruta: &str) -> Option<(&'a str, u64)> {
    release
        .lines()
        .skip_while(|l| l.trim_end() != "SHA256:")
        .skip(1)
        .take_while(|l| l.starts_with(' '))
        .find_map(|l| {
            let mut p = l.split_whitespace();
            let (suma, tamano, r) = (p.next()?, p.next()?, p.next()?);
            (r == ruta).then_some((suma, tamano.parse().ok()?))
        })
}

fn campo<'a>(release: &'a str, nombre: &str) -> Option<&'a str> {
    release.lines().find_map(|l| l.strip_prefix(nombre)?.strip_prefix(':').map(str::trim))
}

pub fn traer(r: &Archivo, obra: &mut Obra<'_>, arbol: &mut Arbol<'_>) -> R<Vec<String>> {
    obra.progreso.paso("Buscando el índice de Debian", 0)?;
    let base = format!("dists/{}/", r.suite);
    let firmado = obra
        .web
        .traer(r.espejos, &format!("{}InRelease", base), 4 * 1024 * 1024)
        .map_err(|f| f.texto("la lista firmada de Debian"))?;
    let release = verificar_en_claro(r.claves, &firmado, ahora()).map_err(|t| format!("la firma de Debian no vale: {}", t))?;
    let release = String::from_utf8_lossy(&release);
    // Una lista firmada de otra rama no vale por esta.
    if campo(&release, "Origin") != Some("Debian") || campo(&release, "Suite") != Some(r.suite) {
        return Err(String::from("la lista firmada no es la de Debian estable"));
    }
    let version = campo(&release, "Codename")
        .filter(|c| !c.is_empty() && c.bytes().all(|b| b.is_ascii_lowercase()))
        .ok_or_else(|| String::from("la lista de Debian no dice su nombre"))?;

    let indice = format!("main/binary-{}/Packages.xz", r.arquitectura);
    let (suma, tamano) = en_release(&release, &indice).ok_or_else(|| format!("la lista de Debian no trae {}", indice))?;
    if tamano > MAX_INDICE || !suma.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(String::from("la lista de Debian trae un índice que no se entiende"));
    }
    obra.progreso.paso("Descargando el índice de paquetes", tamano)?;
    let destino = format!("{}/Packages-{}.xz", obra.descargas, suma);
    // Por su resumen: no cambia aunque el archivo se actualice mientras tanto.
    let por_resumen = format!("{}main/binary-{}/by-hash/SHA256/{}", base, r.arquitectura, suma);
    obra.web.bajar(obra.archivos, r.espejos, &por_resumen, &destino, tamano, Some(suma), &mut obra.progreso)?;

    obra.progreso.paso("Leyendo el índice de paquetes", 0)?;
    let mut flujo = descomprimir(Compresion::Xz, Box::new(DeArchivo::abrir(obra.archivos, &destino)?))?;
    let todos = leer_indice(&mut *flujo, &|| obra.progreso.seguir())?;
    drop(flujo);
    let elegidos = resolver(&todos, r.paquetes)?;

    let mut lista: Vec<(&Paquete, &str)> = Vec::new();
    let mut total = 0u64;
    for nombre in &elegidos {
        let p = todos.get(*nombre).ok_or_else(|| String::from("paquete perdido"))?;
        let archivo = p.archivo.rsplit('/').next().unwrap_or("");
        if !archivo.ends_with(".deb") || archivo.starts_with('.') || p.archivo.contains("..") || p.sha256.len() != 64 {
            return Err(format!("el índice describe mal el paquete «{}»", nombre));
        }
        total = total.saturating_add(p.tamano);
        lista.push((p, archivo));
    }
    let cuantos = lista.len();
    obra.progreso.paso(format!("Descargando {} paquetes", cuantos), total)?;
    let mut hecho = 0u64;
    for (p, archivo) in &lista {
        obra.progreso.base = hecho;
        let destino = format!("{}/{}", obra.descargas, archivo);
        let tope = p.tamano.min(MAX_PAQUETE);
        obra.web.bajar(obra.archivos, r.espejos, &p.archivo, &destino, tope, Some(&p.sha256), &mut obra.progreso)?;
        hecho = hecho.saturating_add(p.tamano);
    }

    // `/usr` unido, antes de que nada caiga en /bin o /lib.
    for nombre in ["bin", "sbin", "lib", "lib64"] {
        let destino = format!("usr/{}", nombre);
        arbol.carpeta(&destino)?;
        arbol.enlace_si_falta(nombre, &destino)?;
    }
    obra.progreso.paso("Desempaquetando Debian (bytes)", 0)?;
    for (_, archivo) in &lista {
        desempaquetar_deb(obra, arbol, archivo)?;
    }

    for (de, a) in [("passwd.master", "etc/passwd"), ("group.master", "etc/group")] {
        let datos = arbol.leer(&format!("usr/share/base-passwd/{}", de))?;
        arbol.escribir(a, &datos, 0o644)?;
    }
    for carpeta in [
        "var/lib/dpkg/info",
        "var/lib/dpkg/updates",
        "var/lib/dpkg/triggers",
        "var/lib/apt/lists/partial",
        "var/cache/apt/archives/partial",
        "var/log/apt",
        "var/lib/nuvarok",
    ] {
        arbol.carpeta(carpeta)?;
    }
    arbol.escribir("var/lib/dpkg/status", b"", 0o644)?;
    arbol.escribir("var/lib/dpkg/available", b"", 0o644)?;
    arbol.escribir("var/lib/dpkg/arch", format!("{}\n", r.arquitectura).as_bytes(), 0o644)?;
    // Los pondrían dash y las alternativas al configurarse; el guion los pide antes.
    arbol.enlace_si_falta("usr/bin/sh", "dash")?;
    arbol.enlace_si_falta("usr/bin/awk", "mawk")?;

    let firmado_por = "/usr/share/keyrings/debian-archive-keyring.pgp";
    let fuentes = format!(
        "Types: deb\nURIs: {m}\nSuites: {v} {v}-updates\nComponents: main\nSigned-By: {f}\n\n\
         Types: deb\nURIs: {s}\nSuites: {v}-security\nComponents: main\nSigned-By: {f}\n",
        m = r.espejos.first().copied().unwrap_or_default(),
        v = version,
        s = r.seguridad,
        f = firmado_por,
    );
    arbol.escribir("etc/apt/sources.list.d/debian.sources", fuentes.as_bytes(), 0o644)?;
    // Ningún paquete arranca servicios al instalarse.
    arbol.escribir("usr/sbin/policy-rc.d", b"#!/bin/sh\nexit 101\n", 0o755)?;
    arbol.escribir(ESTRENAR, GUION.as_bytes(), 0o755)?;

    // Los paquetes quedan donde apt los guarda, para que dpkg los registre.
    let raiz_apt = format!("{}/{}", arbol.raiz(), ARCHIVOS_APT);
    for (_, archivo) in &lista {
        let de = format!("{}/{}", obra.descargas, archivo);
        obra.archivos.renombrar(&de, &format!("{}/{}", raiz_apt, archivo)).map_err(|e| format!("mover {}: {}", archivo, e))?;
    }

    Ok(vec![format!("/bin/sh /{}", ESTRENAR)])
}

/// Los archivos de un `.deb`: su `data.tar`, comprimido como diga su nombre.
fn desempaquetar_deb(obra: &mut Obra<'_>, arbol: &mut Arbol<'_>, archivo: &str) -> R<()> {
    let ruta = format!("{}/{}", obra.descargas, archivo);
    let mut deb = ar(Box::new(DeArchivo::abrir(obra.archivos, &ruta)?))?;
    while let Some(e) = deb.siguiente()? {
        let como = match e.ruta.as_str() {
            "data.tar.xz" => Compresion::Xz,
            "data.tar.zst" => Compresion::Zstd,
            "data.tar.gz" => Compresion::Gzip,
            _ => continue,
        };
        let mut datos = tar(descomprimir(como, Box::new(Dentro(&mut *deb)))?)?;
        return desempaquetar(&mut *datos, arbol, &mut obra.progreso, &mut |_, _| Ok(true));
    }
    Err(format!("{} no trae un data.tar que se entienda", archivo))
}
