with Dis_Crc;
with Dis_Report; use Dis_Report;

package body Dis_Frames
  with SPARK_Mode
is

   function U32_At (At_Pos : Natural) return I64
   is (I64 (Buf (At_Pos)) + I64 (Buf (At_Pos + 1)) * 2**8 + I64 (Buf (At_Pos + 2)) * 2**16
       + I64 (Buf (At_Pos + 3)) * 2**24)
   with Pre => At_Pos <= Buf_Size - 4, Post => U32_At'Result in 0 .. 2**32 - 1;

   procedure Next_Frame
     (Status        : out Frame_Status;
      Kind          : out Natural;
      Payload_First : out Natural;
      Payload_Len   : out Natural)
   is
   begin
      Kind := 0;
      Payload_First := 0;
      Payload_Len := 0;
      loop
         pragma Loop_Invariant (Start <= Fill and then Fill <= Buf_Size);
         pragma Loop_Variant (Increases => Start);
         declare
            Avail : constant Natural := Fill - Start;
         begin
            if Avail < 4 then
               Status := Need_Data;
               return;
            elsif Buf (Start) /= 16#4F# or else Buf (Start + 1) /= 16#41#
              or else Buf (Start + 2) /= 16#46# or else Buf (Start + 3) /= 16#31#
            then
               --  Not the magic OAF1: discard one byte and look again.
               Start := Start + 1;
               Cnt.Bytes_Discarded := Bump (Cnt.Bytes_Discarded);
            elsif Avail < Header_Len then
               Status := Need_Data;
               return;
            else
               declare
                  K   : constant Byte := Buf (Start + 4);
                  Len : constant I64 := U32_At (Start + 32);
               begin
                  if K not in 1 .. 3 or else Buf (Start + 6) /= 0 or else Buf (Start + 7) /= 0
                    or else Len > Max_Payload
                  then
                     Start := Start + 1;
                     Cnt.Bytes_Discarded := Bump (Cnt.Bytes_Discarded);
                  elsif Avail < Header_Len + Natural (Len) + Trailer_Len then
                     Status := Need_Data;
                     return;
                  else
                     declare
                        Body_End : constant Natural := Start + Header_Len + Natural (Len);
                        Want     : constant U32 :=
                          U32 (Buf (Body_End)) + U32 (Buf (Body_End + 1)) * 2**8
                          + U32 (Buf (Body_End + 2)) * 2**16 + U32 (Buf (Body_End + 3)) * 2**24;
                     begin
                        if Dis_Crc.Crc32 (Buf, Start, Body_End - 1) /= Want then
                           Start := Start + 1;
                           Cnt.Bytes_Discarded := Bump (Cnt.Bytes_Discarded);
                        else
                           Status := Frame_Ready;
                           Kind := Natural (K);
                           Payload_First := Start + Header_Len;
                           Payload_Len := Natural (Len);
                           Cur_Total := Header_Len + Natural (Len) + Trailer_Len;
                           return;
                        end if;
                     end;
                  end if;
               end;
            end if;
         end;
      end loop;
   end Next_Frame;

   procedure Accept_Frame is
   begin
      Cnt.Frames := Bump (Cnt.Frames);
      Start := Start + Cur_Total;
   end Accept_Frame;

   procedure Discard_One is
   begin
      Start := Start + 1;
      Cnt.Bytes_Discarded := Bump (Cnt.Bytes_Discarded);
   end Discard_One;

   procedure Compact is
   begin
      if Start > 0 then
         if Start < Fill then
            Buf (0 .. Fill - Start - 1) := Buf (Start .. Fill - 1);
         end if;
         Fill := Fill - Start;
         Start := 0;
      end if;
   end Compact;

   procedure Note_Read (Got : Natural) is
   begin
      Fill := Fill + Got;
   end Note_Read;

   procedure Finish is
   begin
      Cnt.Bytes_Discarded := Count_T'Min (Count_Max, Cnt.Bytes_Discarded + I64 (Fill - Start));
      Start := Fill;
   end Finish;

end Dis_Frames;
