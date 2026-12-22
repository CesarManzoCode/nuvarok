---
id: volumenes
tipo: declaracion
capa: pieza
codigo: usuario/volumenes
depende_de: [comun, biblioteca]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-045]
errores: []
zonas_protegidas:
  - ruta: usuario/volumenes/src/nucleo.rs#confirmar
    huella: ""
    motivo: "Orden de escritura de los metadatos del grupo: texto nuevo en todos los físicos, vaciar, cabeceras, vaciar. Cambiarlo hace que un corte pueda dejar el grupo sin ninguna copia válida."
  - ruta: usuario/volumenes/src/formato.rs#escribir_texto
    huella: ""
    motivo: "La copia nueva nunca pisa la vigente dentro del anillo."
  - ruta: usuario/volumenes/src/delgado.rs#confirmar
    huella: ""
    motivo: "Solo escribe en bloques que la versión en disco no usa; el superbloque va al final. Los desplazamientos son los de dm-thin."
  - ruta: usuario/volumenes/src/excepciones.rs#anotar
    huella: ""
    motivo: "El área siguiente se pone a cero antes de llenar la anterior; si no, al cargar se leen excepciones que no existen."
---

# volumenes

Volúmenes lógicos en el formato de LVM2 sobre aparatos de bloques
(`comun::bloques::AparatoBloques`). Es una biblioteca: no habla con ningún
disco; recibe los aparatos de quien la usa (el servicio de capas). Formato y
principios: [I-043](../investigacion/externa/I-043.md). Código propio
([D-011](../decisiones/D-011.md)).

## Qué hace y qué promete

- `reconocer(aparato)`: si es un volumen físico, su identificador, tamaño,
  comienzo de datos y el grupo y la secuencia de sus metadatos.
- `Grupo::crear` / `Grupo::abrir` (`Grupo` es `GrupoDe<'static>`; `GrupoDe`
  admite aparatos prestados). Crear rechaza un aparato que ya esté en un grupo.
  Abrir toma la copia de metadatos con la secuencia más alta, reescribe las
  atrasadas o dañadas, aplica los mensajes pendientes de la reserva delgada y
  termina las uniones a medias. Con `solo_lectura` no escribe nada. Con `parcial`
  abre aunque falten físicos y los volúmenes que los usan no abren.
- Operaciones: `informacion`, `volumenes`, `crear_volumen`, `borrar_volumen`,
  `renombrar`, `redimensionar`, `instantanea`, `unir_instantanea`,
  `agregar_fisico`, `quitar_fisico`, `mover_extensiones`, `abrir_volumen`,
  `cerrar`. Un volumen abierto es un `AparatoBloques`; su último fallo completo
  está en `ultimo_error` ([D-035](../decisiones/D-035.md)).
- **Tipos:** lineal; en franjas; espejo (segmento `mirror`, con diario en disco o
  sin él); instantánea clásica (almacén persistente de excepciones, escribible;
  se invalida al llenarse); reserva delgada (depósito y volúmenes delgados, con
  instantáneas delgadas). `zero` se lee como ceros.
- **Se reconocen y se rechazan con su explicación:** `raid*` (los da la pieza
  `raid`), cualquier otro tipo de segmento, `error`, origen externo de un
  delgado, un `pvmove` de LVM2 a medias, una reserva con instantánea de
  metadatos tomada o que pide `thin_check`.
- **Volumen delgado sin depósito dicho** (`Tipo::Delgado`): usa el del grupo; si
  no hay, crea `deposito` con la mitad de lo libre (o el tamaño pedido si es más
  de la mitad y cabe), bloques de 64 KiB.
- **Cambios de tamaño:** lineal y franjas crecen y achican (las franjas, en
  múltiplos de su número); espejo y delgado también; en una instantánea cambia su
  almacén; un depósito solo crece. No se cambia un volumen abierto (salvo
  depósito y almacén) ni un origen con instantáneas. Achicar pierde lo que queda
  fuera: no se sabe qué hay encima.
- **Un corte en cualquier punto** deja un grupo válido con el estado anterior o
  el nuevo. `mover_extensiones` copia y confirma por trozos: cortado, se vuelve a
  llamar. La unión de una instantánea vacía su almacén del final hacia atrás y se
  reanuda al abrir.
- **Lo que no se entiende del texto se conserva:** el árbol leído se modifica en
  su sitio. Los comentarios no se guardan.
- El tamaño de bloque de un volumen es el mayor de sus físicos.

## Se toca libremente

- Tamaños de trozo de copia, lotes de la unión y extensiones por paso.
- La política de reparto de extensiones (cuidando que las copias de un espejo y
  las columnas de unas franjas queden en físicos distintos).
- El tamaño que se da a los metadatos de un depósito.

## No tocar sin revisar

- `nucleo.rs#confirmar`: el orden texto → vaciar → cabecera → vaciar.
- `formato.rs#escribir_texto`: el texto nuevo no pisa el vigente.
- `delgado.rs#confirmar`: la versión en disco no se sobrescribe; los campos son
  los de `dm-thin` y `thin_check` los comprueba.
- `excepciones.rs#anotar`: orden entre área siguiente, par y datos.

## Dónde tener más cuidado

- Antes de confirmar un árbol, lo que señala ya debe estar en disco (patas de un
  espejo, almacén, metadatos de un depósito): `con_arbol`.
- Los datos de un volumen nuevo solo se escriben en extensiones que el árbol
  vigente tiene libres.
- La transacción del depósito en el texto y en el superbloque van juntas, con el
  mensaje `message1` entre medias, como hace LVM2.
- Los bloques de datos delgados liberados no se reutilizan hasta confirmar.
- Cada confirmación de la reserva reescribe sus árboles enteros: cuesta según el
  tamaño de los metadatos y deja sin compartir los nodos que `dm-thin` compartía
  entre instantáneas.
- La compatibilidad con las herramientas de LVM2 y con `dm-thin` está escrita
  según el formato; a 2026-12-21 no se ha contrastado con un grupo hecho por
  ellas ni con `vgck` o `thin_check`.

## Pruebas

En `inicio`, sección de volúmenes: en discos en memoria, creación y
reconocimiento; texto con claves desconocidas; lineal y franjas (reabrir, crecer,
achicar, renombrar, borrar); espejo; instantánea (escritura, llenado, unión);
reserva delgada; físico faltante; área de metadatos dañada; corte en cada
escritura de crear, renombrar, instantánea, unión y delgado; agregar, mover
(con cortes) y quitar físicos. En la zona `Volumenes` de la USB, un grupo de dos
físicos con un volumen en franjas, FAT encima y una instantánea, cerrado y vuelto
a abrir.
