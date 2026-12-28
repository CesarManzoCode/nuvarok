---
id: udf
tipo: declaracion
capa: pieza
codigo: usuario/udf
depende_de: [comun]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# udf

## Qué hace y qué promete
Lee UDF hasta 2.60: particiones físicas, con reserva de paquetes, virtuales
(VAT de 2.00 en adelante) y de metadatos, datos dentro de la ficha, enlaces y
aparatos, con el contrato de sistema de archivos de `comun`. Solo lectura.
En un disco de varias
sesiones monta la que empieza en `OpcionesMontaje::sesion` (`reconocer_sesion`). La monta
[archivos](archivos.md). Fuentes: I-104 e [I-129](../investigacion/externa/I-129.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Ninguna zona protegida todavía.

## Dónde tener más cuidado
Un fallo `Pendiente` del aparato sale tal cual: no es un daño ni pide probar otra copia.
Las tablas de reparto y las cadenas de extensiones: un disco dañado no debe dar vueltas sin fin.

## Pruebas
No tiene. Nada de esta pieza se ha compilado ni probado con un aparato.

## Lo que falta
- VAT de UDF 1.50, estrategia 4096, corrientes con nombre y atributos
  extendidos con nombre.
- Bloque lógico distinto del sector del aparato.
