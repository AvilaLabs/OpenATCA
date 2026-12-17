with Dis_Types;    use Dis_Types;
with Dis_Report;   use Dis_Report;
with Dis_Conflict; use Dis_Conflict;
with Dis_Frames;
with Dis_Ads;
with Dis_Engine;
with Dis_Tracker;
with Dis_Out;
with Dis_IO;

package body Dis_Run
  with SPARK_Mode
is

   use type Dis_Engine.Verdict;
   use type Dis_Ads.Payload_Class;
   use type Dis_IO.Read_Status;

   Max_Cycles      : I64 := 0;       --  0 for no limit
   Last_Frame_Wall : I64 range 0 .. 2**50 := 0;   --  wall time of the last frame read
   Last_Write_Wall : I64 range 0 .. 2**50 := 0;   --  wall time of the last write
   Last_Cycle_Us   : I64 range 0 .. 2**50 := 0;
   Failed          : Boolean := False;            --  the output cannot be written
   Reached_Max     : Boolean := False;

   procedure Get_Wall (Ms : out I64) is
   begin
      Dis_IO.Wall_Ms (Ms);
   end Get_Wall;

   procedure Get_Wall_Info (W : out Dis_Engine.Wall_Info) is
      Now : I64;
   begin
      Dis_IO.Wall_Ms (Now);
      W := (Wall_Ms      => Now,
            Input_Age_Ms => Clamp (Now - Last_Frame_Wall, 0, 2**50),
            Cycle_Us     => Last_Cycle_Us);
   end Get_Wall_Info;

   procedure Note_Frame_Read is
      Now : I64;
   begin
      Dis_IO.Wall_Ms (Now);
      Last_Frame_Wall := Now;
   end Note_Frame_Read;

   --  Writes the block in Dis_Out as one piece.
   procedure Flush is
      Ok : Boolean;
   begin
      if not Failed then
         Dis_IO.Write_Out (Dis_Out.Buf, Dis_Out.Len, Ok);
         if not Ok then
            Failed := True;
         end if;
         Dis_IO.Wall_Ms (Last_Write_Wall);
      end if;
   end Flush;

   procedure Emit_And_Write is
      T0, T1 : I64;
      W      : Dis_Engine.Wall_Info;
   begin
      Dis_IO.Mono_Us (T0);
      Get_Wall_Info (W);
      Dis_Engine.Emit_Cycle (W);
      Flush;
      Dis_IO.Mono_Us (T1);
      Last_Cycle_Us := Clamp (T1 - T0, 0, 2**50);
      if Max_Cycles > 0 and then I64 (Dis_Engine.Cycles) >= Max_Cycles then
         Reached_Max := True;
      end if;
   end Emit_And_Write;

   procedure Handle_Report (R : Report) is
      V : Dis_Engine.Verdict;
   begin
      Dis_Engine.Pre_Check (R, V);
      if V = Dis_Engine.Proceed then
         while Dis_Engine.Cycle_Due (R.Time) and then not Reached_Max and then not Failed loop
            Emit_And_Write;
         end loop;
         Dis_Tracker.Process (R);
      end if;
   end Handle_Report;

   --  DIS-1 and DIS-2: what a frame is, and what its payload is.
   procedure Handle_Frame (Kind : Natural; Payload_First : Natural; Payload_Len : Natural)
   with Pre => Payload_First = Dis_Frames.Start + Dis_Frames.Header_Len
               and then Payload_Len <= Dis_Frames.Max_Payload
               and then Payload_First + Payload_Len + Dis_Frames.Trailer_Len <= Dis_Frames.Fill
               and then Dis_Frames.Cur_Total
                        = Dis_Frames.Header_Len + Payload_Len + Dis_Frames.Trailer_Len
               and then Dis_Frames.Start + Dis_Frames.Cur_Total <= Dis_Frames.Fill,
        Post => Dis_Frames.Start <= Dis_Frames.Fill
   is
      Class   : Dis_Ads.Payload_Class;
      Version : Dis_Ads.Version_T;
      Rec_Len, Count : Natural;
   begin
      if Kind /= Dis_Frames.Kind_Message then
         Cnt.Frames_Not_Message := Bump (Cnt.Frames_Not_Message);
         Dis_Frames.Accept_Frame;
         Note_Frame_Read;
         return;
      end if;
      Dis_Ads.Classify (Dis_Frames.Buf, Payload_First, Payload_Len, Class, Version, Rec_Len, Count);
      case Class is
         when Dis_Ads.Not_Ads =>
            Cnt.Payloads_Not_Ads := Bump (Cnt.Payloads_Not_Ads);
            Dis_Frames.Accept_Frame;
         when Dis_Ads.Bad_Length =>
            --  Not a frame: its bytes are discarded as in DIS-1.
            Dis_Frames.Discard_One;
         when Dis_Ads.Refused =>
            Cnt.Payloads_Refused := Bump (Cnt.Payloads_Refused);
            Dis_Frames.Accept_Frame;
         when Dis_Ads.Good =>
            for N in 0 .. Count - 1 loop
               declare
                  R  : Report;
                  Ok : Boolean;
               begin
                  Dis_Ads.Read_Record (Dis_Frames.Buf, Payload_First, Rec_Len, N, Count, R, Ok);
                  Cnt.Records := Bump (Cnt.Records);
                  if Ok then
                     Handle_Report (R);
                  else
                     Cnt.Records_Dropped := Bump (Cnt.Records_Dropped);
                  end if;
               end;
            end loop;
            Dis_Frames.Accept_Frame;
      end case;
      if Class /= Dis_Ads.Bad_Length then
         Note_Frame_Read;
      end if;
   end Handle_Frame;

   --  Waits for input; while it does not come, writes a heartbeat when nothing has been written
   --  for a second (DIS-5). Returns when the input can be read.
   procedure Wait_For_Input is
      Ready : Boolean := False;
      Now   : I64;
      W     : Dis_Engine.Wall_Info;
   begin
      while not Ready and then not Failed loop
         Dis_IO.Wait_Input (200, Ready);
         if not Ready then
            Get_Wall (Now);
            if Now - Last_Write_Wall >= 1_000 then
               Get_Wall_Info (W);
               Dis_Engine.Write_Heartbeat (W);
               Flush;
            end if;
         end if;
      end loop;
   end Wait_For_Input;

   procedure Main (Code : out Natural) is
      Cfg     : Dis_IO.Config;
      H_M     : I64;
      V_Ft    : I64;
      Status  : Dis_Frames.Frame_Status;
      Kind, Payload_First, Payload_Len : Natural;
      Reason_Ended : Boolean := False;
   begin
      Code := 0;
      Dis_IO.Setup (Cfg);
      if not Cfg.Valid then
         Code := 2;
         return;
      end if;
      H_M := (if Cfg.H_Given then Cfg.Min_H_M else 9_260);
      V_Ft := (if Cfg.V_Given then Cfg.Min_V_Ft else 1_000);
      if not Minima_Ok (H_M, V_Ft) then
         Dis_IO.Say_Error ("--min-h-m takes 926 to 100000 and --min-v-ft 200 to 100000");
         Code := 2;
         return;
      end if;
      Max_Cycles := Cfg.Max_Cycles;
      Note_Frame_Read;
      Last_Write_Wall := Last_Frame_Wall;
      Dis_Engine.Init ((H => H_M * 1_000, V => V_Ft * 1_000));
      Flush;
      while not Failed and then not Reached_Max and then not Reason_Ended loop
         pragma Loop_Invariant (Dis_Frames.Start <= Dis_Frames.Fill);
         Dis_Frames.Next_Frame (Status, Kind, Payload_First, Payload_Len);
         case Status is
            when Dis_Frames.Frame_Ready =>
               Handle_Frame (Kind, Payload_First, Payload_Len);
            when Dis_Frames.Need_Data =>
               Dis_Frames.Compact;
               Wait_For_Input;
               declare
                  Got : Natural;
                  St  : Dis_IO.Read_Status;
               begin
                  if not Failed then
                     Dis_IO.Read_Some (Dis_Frames.Buf, Dis_Frames.Fill, Dis_Frames.Chunk_Size,
                                       Got, St);
                     case St is
                        when Dis_IO.Got_Data =>
                           Dis_Frames.Note_Read (Got);
                        when others =>
                           Reason_Ended := True;
                           Dis_Frames.Finish;
                           while Dis_Engine.Cycle_Due_At_End and then not Reached_Max
                             and then not Failed
                           loop
                              Emit_And_Write;
                           end loop;
                           Dis_Engine.Write_End
                             (if St = Dis_IO.End_Of_Input then "end_of_input"
                              else "read_error:io");
                           Flush;
                     end case;
                  end if;
               end;
         end case;
      end loop;
      if Reached_Max and then not Failed then
         Dis_Engine.Write_End ("max_cycles");
         Flush;
      end if;
      if Failed then
         Code := 1;
      end if;
   end Main;

end Dis_Run;
