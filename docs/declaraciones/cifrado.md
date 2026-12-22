---
id: cifrado
tipo: declaracion
capa: pieza
codigo: usuario/cifrado
depende_de: [comun, biblioteca, cripto]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-045]
errores: []
zonas_protegidas:
  - ruta: usuario/cifrado/src/volumen.rs#traducir
    huella: ""
    motivo: "Lo único que impide leer o escribir fuera de la zona de datos y pisar la cabecera."
  - ruta: usuario/cifrado/src/luks2.rs#guardar
    huella: ""
    motivo: "Orden de escritura de las dos copias, con vaciado entre ellas: cambiarlo puede dejar el volumen sin ninguna copia buena tras un corte."
  - ruta: usuario/cifrado/src/luks2.rs#agregar
    huella: ""
    motivo: "Dónde va el material de cada ranura y el JSON que cryptsetup valida; un solape destruye otra clave."
  - ruta: usuario/cifrado/src/luks2.rs#quitar
    huella: ""
    motivo: "Destruye material de clave y protege la última."
  - ruta: usuario/cifrado/src/luks2.rs#formatear
    huella: ""
    motivo: "Borra lo que había y crea la clave del volumen."
  - ruta: usuario/cifrado/src/af.rs#dividir
    huella: ""
    motivo: "La división antiforense: un cambio deja de abrir todas las ranuras."
  - ruta: usuario/cifrado/src/sectores.rs#procesar
    huella: ""
    motivo: "El número de sector del vector inicial (en unidades de 512): equivocarlo deja ilegibles los datos."
---

# cifrado

El cifrado de disco de Nuvarok (`usuario/cifrado`, punto 15), escrito el
2026-12-21: un aparato de bloques cifrado encima de otro, en formato LUKS2
(LUKS1 para abrir). Es un formato público que usan varios sistemas, no una
parte de Linux ([D-011](../decisiones/D-011.md),
[D-031](../decisiones/D-031.md)). Lo usa el servicio `capas`. Lo aprendido
está en [I-041](../investigacion/externa/I-041.md).

## Qué hace y qué promete
- `reconocer`: qué volumen hay, sin escribir (`Info`).
- `formatear` (`Opciones`): borra todo antes de la zona de datos y crea un
  LUKS2 con `aes-xts-plain64`, una ranura Argon2id (o PBKDF2) y resumen
  PBKDF2-SHA-256. Por omisión: clave de 512 bits, 256 MiB y 4 pasadas con 4
  carriles, datos a 16 MiB, sector igual al bloque del aparato.
- `abrir`: acepta cualquier cosa que apunte a un aparato (una caja es lo
  normal) y la devuelve si falla. `Cifrado` es un aparato de bloques que solo
  alcanza la zona de datos.
- `agregar_clave`, `quitar_clave` (por frase), `quitar_ranura`,
  `cambiar_clave`, `informacion`, `cerrar` (borra las claves y devuelve el
  aparato). La última clave no se quita.
- Cabecera doble con sumas y secuencia: vale la buena más nueva; la otra se
  rehace al abrir con escritura. Sin ninguna buena, el error dice qué falla en
  cada una.
- Abre: LUKS2 con argon2id, argon2i o pbkdf2; LUKS1 con sha1, sha256 o
  sha512; cifrados `aes-xts-plain64`/`plain` y `aes-cbc` con `essiv:sha256`,
  `plain` o `plain64`.
- No hace, y lo dice como error: otras cifras, integridad, varios segmentos,
  recifrado a medias, cabecera separada, cambiar claves de LUKS1.

## Se toca libremente
Mensajes, `Info`, valores por omisión de `Opciones`.

## No tocar sin revisar
Las zonas del encabezado, cada una con su motivo.

## Dónde tener más cuidado
- Un volumen con Argon2id de mucha memoria (cryptsetup usa hasta 1 GiB) pide
  esa memoria para abrirse; si no la hay, es un error de Argon2.
- Argon2 es escalar: abrir tarda más que en cryptsetup con los mismos costos.
- Las ranuras de prioridad 0 no se prueban al abrir.
- XTS no autentica: quien altere el disco cambia los datos sin que se note.
- Las ranuras nuevas de un volumen ajeno se escriben con `aes-xts-plain64` de
  512 bits y SHA-256, sea cual sea el cifrado de sus datos.

## Pruebas
La sección `cifrado` de [inicio](inicio.md): abre un LUKS2 y un LUKS1 hechos
por cryptsetup (guardados en `pruebas/cifrado_volumenes`) y descifra sus
sectores; en un disco en memoria formatea, abre, no sale de la zona ni toca la
cabecera, claves, copias dañadas, sectores de 4096, un FAT encima; y en la
zona propia de la USB lo mismo, comprobando
que en la USB no se ve el texto. Que cryptsetup abra lo formateado aquí no se
comprueba en ninguna prueba: se escribió según la especificación y las
comprobaciones que hace cryptsetup.
